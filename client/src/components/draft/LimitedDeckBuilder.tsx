import { useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import { useTranslation } from "react-i18next";

import { useDeckCardData } from "../../hooks/useDeckCardData";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { formatMetadata } from "../../data/formatRegistry";
import {
  commanderPartnerCandidates,
  commanderCandidates,
  isCardCompanion,
} from "../../services/engineRuntime";
import { menuButtonClass } from "../menu/buttonStyles";
import { PopoverMenu } from "../menu/PopoverMenu";
import { CommanderPanel } from "../deck-builder/CommanderPanel";
import { ExportDeckControl } from "../deck-builder/ExportDeckControl";
import type { GameFormat } from "../../adapter/types";
import { countDeckEntriesByName, expandParsedDeck, type DeckEntry, type ParsedDeck } from "../../services/deckParser";
import {
  evaluateDeckCompatibility,
  type DeckCompatibilityResult,
} from "../../services/deckCompatibility";
import { draftSubmissionToParsedDeck } from "../../services/draftDeckAutosave";
import { netCompanionFromPoolSideboard } from "../../services/savedDeckProjection";
import { companionHasDraftedCopyOutsideDeck } from "../../viewmodel/limitedCompanion";
import {
  type DeckRegistrationRoute,
  type DraftCardInstance,
  type DraftPlayerView,
  type DraftWorkspaceDeckRow,
  type DraftWorkspaceDeckSectionKind,
} from "../../adapter/draft-adapter";
import type { CardHoverInfo } from "../card/CardPreview";
import { HoverCardPreview } from "../card/HoverCardPreview";
import { ManaCurve } from "./ManaCurve";
import { AverageManaCost, DeckStatistics } from "./DeckStatistics";
import { DraftLogModal } from "./DraftLogModal";
import { SampleHandControl } from "./SampleHandControl";
import { DraftWorkspace } from "./workspace/DraftWorkspace";
import { DeckTextList, type DeckTextListRow, type DeckTextListSection } from "./workspace/DeckTextList";
import { CardInspector } from "./workspace/CardInspector";
import { PreferencesModal } from "../settings/PreferencesModal";
import type { WorkspaceOrderingSnapshot } from "./workspace/usePoolOrdering";
import { useDraftWorkspaceDrag } from "./workspace/useDraftWorkspaceDrag";
import { useWorkspaceDeckAnalysis } from "./workspace/useWorkspaceDeckAnalysis";
import {
  workspaceStatesEqual,
  type DraftCardPlacement,
  type DraftWorkspaceState,
  type WorkspaceArrangement,
  type WorkspaceCommit,
  type WorkspaceEditBaseline,
} from "./workspace/types";
import {
  activateWorkspaceInstance,
  clearWorkspaceDeck,
  manaValueColumn,
  normalizeWorkspaceForBoardGeometry,
  projectWorkspaceRegistration,
  resolveDraftWorkspacePolicy,
  workspaceAdditionCapacity,
} from "./workspace/workspacePlacement";
import {
  DRAFT_WORKSPACE_COLLAPSED_SIDEBOARD_CARD_WIDTH_PX,
  resolveDraftBuilderLayout,
  resolveDraftPhoneBuilderLayout,
  sameBoardArrangement,
  type DraftWorkspacePreferences,
  type ResponsiveDraftLayout,
} from "./workspace/workspacePreferences";
import {
  countProjectedNames,
  projectDeckNames,
  projectWorkspacePartition,
} from "./workspace/workspaceProjection";

// ── Constants ───────────────────────────────────────────────────────────

const LAND_COLOR_CLASSES: Record<string, string> = {
  Plains: "bg-yellow-200",
  Island: "bg-blue-400",
  Swamp: "bg-slate-400",
  Mountain: "bg-red-500",
  Forest: "bg-green-500",
  Wastes: "bg-neutral-300",
};

/** The List layout's color bar for a card's colors; several colors read gold. */
const COLOR_BAR_CLASSES: Record<string, string> = {
  W: "bg-amber-100",
  U: "bg-blue-400",
  B: "bg-purple-400",
  R: "bg-red-500",
  G: "bg-green-500",
};

/** The title of each engine Deck section. */
const DECK_SECTION_LABEL_KEYS = {
  creatures: "limitedDeck.list.creatures",
  noncreature_spells: "limitedDeck.list.spells",
  lands: "limitedDeck.list.lands",
  unresolved: "workspace.headers.unclassified",
} as const satisfies Record<DraftWorkspaceDeckSectionKind, string>;

const MANA_PIP_SYMBOLS = ["W", "U", "B", "R", "G"] as const;
const MANA_PIP_COLOR_KEYS = ["white", "blue", "black", "red", "green"] as const;

const DECKBUILDING_INTERACTION = {
  interactionGeneration: 0,
  interactionGenerationCause: "lifecycle",
  pickInteractionLocked: false,
  pendingPickIntent: null,
} as const;

// ── Land row ────────────────────────────────────────────────────────────

interface ManaPip {
  /** WUBRG index the total belongs to. */
  index: number;
  /** The Deck's colored mana produced in that color. */
  count: number;
}

interface LandRowProps {
  name: string;
  colorClass: string;
  /** `null` while the draft engine has not counted the Deck. */
  count: number | null;
  /** Each colored total paired with its WUBRG index and mana symbol. */
  pips?: readonly ManaPip[] | null;
  pipsPending?: boolean;
  showPipsColumn?: boolean;
  onDecrement: () => void;
  onIncrement: () => void;
  incrementDisabled?: boolean;
  locked?: boolean;
}

function LandRow({
  name,
  colorClass,
  count,
  pips = null,
  pipsPending = false,
  showPipsColumn = false,
  onDecrement,
  onIncrement,
  incrementDisabled,
  locked,
}: LandRowProps) {
  const { t } = useTranslation("draft");
  const removable = count !== null && count > 0;
  return (
    <div data-land-row={name} className="flex items-center gap-2">
      <div className={`h-3 w-3 shrink-0 rounded-full ${colorClass}`} />
      <span className="flex-1 text-sm text-white/60">{name}</span>
      {showPipsColumn && (
        <span
          data-land-pips={name}
          aria-busy={pipsPending || undefined}
          className="flex w-auto shrink-0 items-center justify-end gap-1 text-right text-xs tabular-nums text-white/50"
        >
          {pips === null ? "—" : pips.map(({ index, count }) => (
            <span
              key={index}
              data-land-pip={index}
              className="inline-flex items-baseline gap-0.5"
            >
              <span className="sr-only">{`${t(`pool.groups.${MANA_PIP_COLOR_KEYS[index]}`)} `}</span>
              <span aria-hidden="true">{MANA_PIP_SYMBOLS[index]}</span>
              <span>{count}</span>
            </span>
          ))}
        </span>
      )}
      <button
        type="button"
        onClick={onDecrement}
        disabled={locked || !removable}
        aria-label={t("limitedDeck.removeCard", { name })}
        className={menuButtonClass({ tone: "neutral", size: "icon", disabled: !removable, className: "font-bold" })}
      >
        -
      </button>
      <span data-land-count={name} className="w-6 text-center text-sm tabular-nums text-white">{count ?? "—"}</span>
      <button
        type="button"
        onClick={onIncrement}
        disabled={locked || incrementDisabled}
        aria-label={t("limitedDeck.addCard", { name })}
        className={menuButtonClass({ tone: "neutral", size: "icon", className: "font-bold" })}
      >
        +
      </button>
    </div>
  );
}

// ── Helpers ─────────────────────────────────────────────────────────────

function sameOrderedNames(left: readonly string[], right: readonly string[]): boolean {
  return left.length === right.length && left.every((name, index) => name === right[index]);
}

function countNames(names: readonly string[]): Map<string, number> {
  const counts = new Map<string, number>();
  for (const name of names) counts.set(name, (counts.get(name) ?? 0) + 1);
  return counts;
}

/** An order-independent identity for a deck's name multiset. */
function multisetKey(counts: ReadonlyMap<string, number>): string {
  return JSON.stringify([...counts].sort(([left], [right]) => left.localeCompare(right)));
}

function namesAreBacked(names: readonly string[], counts: ReadonlyMap<string, number>): boolean {
  const remaining = new Map(counts);
  return names.every((name) => {
    const count = remaining.get(name) ?? 0;
    if (count <= 0) return false;
    remaining.set(name, count - 1);
    return true;
  });
}

function useCommanderDesignation({
  commandersRequired,
  deckFormat,
  deckEntries,
  draftSetCodes,
}: {
  commandersRequired: number;
  deckFormat: GameFormat | null;
  deckEntries: DeckEntry[];
  draftSetCodes: readonly string[];
}) {
  const [commanders, setCommanders] = useState<string[]>([]);
  const candidateRequest = useMemo(() => commandersRequired === 0 || !deckFormat
    ? null
    : {
        ...expandParsedDeck({ main: deckEntries, sideboard: [], commander: commanders }),
        selected_format: deckFormat,
        draft_set_codes: draftSetCodes,
      }, [commandersRequired, deckFormat, deckEntries, commanders, draftSetCodes]);
  const [candidateAnswer, setCandidateAnswer] = useState<{
    request: NonNullable<typeof candidateRequest>;
    result: { names: string[] } | { failed: true };
  } | null>(null);
  const result = candidateAnswer?.request === candidateRequest ? candidateAnswer.result : null;
  const commanderCandidateNames = result && "names" in result ? result.names : null;
  const eligibilityFailed = result !== null && "failed" in result;
  const commandersRef = useRef(commanders);
  const requestGenerationRef = useRef(0);
  // Advanced by every designation edit the PLAYER intends (set, partner check,
  // remove) and by nothing automatic -- candidate answers and the pruning of
  // unbacked names leave it alone. Clear's Undo restores a designation only
  // while this still equals the revision Clear recorded.
  const userRevisionRef = useRef(0);
  // While set, the designation was just restored for the Undo workspace whose
  // name multiset is `deckKey`; until that workspace is observed, the cleared
  // input it replaces cannot prune the restored names.
  const restoreGuardRef = useRef<{ deckKey: string } | null>(null);
  const deckCounts = useMemo(
    () => countDeckEntriesByName(deckEntries),
    [deckEntries],
  );
  const deckCountsRef = useRef(deckCounts);
  commandersRef.current = commanders;

  useEffect(() => {
    return () => {
      requestGenerationRef.current += 1;
    };
  }, [commandersRequired, deckFormat]);

  useLayoutEffect(() => {
    deckCountsRef.current = deckCounts;
  }, [deckCounts]);

  useEffect(() => {
    if (commandersRequired === 0 || !deckFormat) {
      requestGenerationRef.current += 1;
      commandersRef.current = [];
      setCommanders((current) => current.length === 0 ? current : []);
      setCandidateAnswer(null);
    }
  }, [commandersRequired, deckFormat]);

  useEffect(() => {
    if (!candidateRequest) return;
    let cancelled = false;
    commanderCandidates(candidateRequest, "commanders-inside")
      .then((names) => {
        if (!cancelled) setCandidateAnswer({ request: candidateRequest, result: { names } });
      })
      .catch(() => {
        if (!cancelled) setCandidateAnswer({ request: candidateRequest, result: { failed: true } });
      });
    return () => { cancelled = true; };
  }, [candidateRequest]);

  const handleSetCommander = useCallback((cardName: string) => {
    if (!commanderCandidateNames?.includes(cardName)) return;
    userRevisionRef.current += 1;
    const premise = [...commandersRef.current];
    const generation = ++requestGenerationRef.current;
    void (async () => {
      let pairs = false;
      if (premise.length === 1) {
        try {
          pairs = (
            await commanderPartnerCandidates(premise[0], [cardName], draftSetCodes)
          ).includes(cardName);
        } catch {
          return;
        }
      }
      if (
        generation !== requestGenerationRef.current
        || !sameOrderedNames(commandersRef.current, premise)
      ) return;

      // CR 702.124g: partner can never produce more than two commanders.
      const next = pairs && premise.length === 1 ? [...premise, cardName] : [cardName];
      if (next.length > 2 || !namesAreBacked(next, deckCountsRef.current)) return;
      setCommanders((current) => {
        if (
          generation !== requestGenerationRef.current
          || !sameOrderedNames(current, premise)
          || !namesAreBacked(next, deckCountsRef.current)
        ) return current;
        commandersRef.current = next;
        return next;
      });
    })();
  }, [commanderCandidateNames, draftSetCodes]);

  const handleRemoveCommander = useCallback((cardName: string) => {
    userRevisionRef.current += 1;
    requestGenerationRef.current += 1;
    setCommanders((current) => {
      const index = current.indexOf(cardName);
      if (index < 0) return current;
      const next = [...current.slice(0, index), ...current.slice(index + 1)];
      commandersRef.current = next;
      return next;
    });
  }, []);

  useEffect(() => {
    const guard = restoreGuardRef.current;
    if (guard !== null) {
      // The cleared deck the restore replaces never prunes the restored names.
      if (guard.deckKey !== multisetKey(deckCounts)) return;
      restoreGuardRef.current = null;
    }
    setCommanders((current) => {
      const remaining = new Map(deckCounts);
      const next = current.filter((name) => {
        const count = remaining.get(name) ?? 0;
        if (count <= 0) return false;
        remaining.set(name, count - 1);
        return true;
      });
      if (next.length === current.length) return current;
      requestGenerationRef.current += 1;
      commandersRef.current = next;
      return next;
    });
  }, [deckCounts]);

  const userRevision = useCallback(() => userRevisionRef.current, []);

  /**
   * Restore a designation for an accepted Undo. `deckNames` is the exact name
   * multiset of the workspace the store installed for that Undo. CR 903.3: a
   * commander is a card of the deck, so each designated card must be present in
   * the restored deck -- the names are restored only when that multiset holds
   * at least as many copies of each name as are designated -- and any pending
   * edit begun against the cleared deck is abandoned.
   */
  const restoreDesignation = useCallback((names: readonly string[], deckNames: readonly string[]) => {
    const counts = countNames(deckNames);
    if (names.length === 0 || !namesAreBacked(names, counts)) return false;
    requestGenerationRef.current += 1;
    restoreGuardRef.current = { deckKey: multisetKey(counts) };
    const next = [...names];
    commandersRef.current = next;
    setCommanders(next);
    return true;
  }, []);

  return {
    commanders,
    eligibilityFailed,
    commanderCandidateNames,
    handleSetCommander,
    handleRemoveCommander,
    userRevision,
    restoreDesignation,
    designationSatisfied: commanders.length >= commandersRequired,
  };
}

function useLimitedCompanion({
  pool,
  mainDeckNames,
  initialCompanion = null,
  onCompanionSelect,
}: {
  pool: DraftCardInstance[];
  /** The main deck's card names, one entry per copy. */
  mainDeckNames: readonly string[];
  /**
   * The companion the player's last accepted submission designated. The
   * builder starts from it, so reopening a submitted deck keeps an unchanged
   * designation and only an explicit removal clears it.
   */
  initialCompanion?: string | null;
  onCompanionSelect?: (cardName: string) => void;
}) {
  const [selectedCompanion, setCompanion] = useState<string | null>(initialCompanion);
  // The accepted designation can arrive AFTER mount (a rejoin restores it from
  // the host's authoritative view once the handshake completes). Adopt it unless
  // the player has already edited the designation this session: an unsaved local
  // choice is never clobbered by a late restore. Once the host's accepted value
  // equals the local one, that edit is saved and later restores apply again.
  const selectedCompanionRef = useRef(selectedCompanion);
  selectedCompanionRef.current = selectedCompanion;
  const companionEditedLocally = useRef(false);
  const lastInitialCompanion = useRef(initialCompanion);
  useEffect(() => {
    if (lastInitialCompanion.current === initialCompanion) return;
    lastInitialCompanion.current = initialCompanion;
    if (!companionEditedLocally.current) {
      setCompanion(initialCompanion);
    } else if (selectedCompanionRef.current === initialCompanion) {
      companionEditedLocally.current = false;
    }
  }, [initialCompanion]);
  const [companionCandidates, setCompanionCandidates] = useState<string[] | null>(null);
  const [eligibilityFailed, setEligibilityFailed] = useState(false);

  const poolCardNames = useMemo(
    () => [...new Set(pool.map((c) => c.name).filter(Boolean))],
    [pool],
  );

  useEffect(() => {
    let cancelled = false;
    Promise.all(
      poolCardNames.map(async (name) => [name, await isCardCompanion(name)] as const),
    )
      .then((results) => {
        if (cancelled) return;
        setCompanionCandidates(results.filter(([, isComp]) => isComp).map(([name]) => name));
        setEligibilityFailed(false);
      })
      .catch(() => {
        if (cancelled) return;
        setCompanionCandidates(null);
        setEligibilityFailed(true);
      });
    return () => {
      cancelled = true;
    };
  }, [poolCardNames]);

  useEffect(() => {
    if (
      selectedCompanion
      && companionCandidates !== null
      && !companionCandidates.includes(selectedCompanion)
    ) {
      setCompanion(null);
    }
  }, [selectedCompanion, companionCandidates]);

  // CR 702.139a + CR 100.4b: the designation is a card the player owns outside
  // the game, i.e. a drafted copy the main deck does not use. The ENGINE decides
  // that (the rule submission enforces); the selection stays, but only a backed
  // one is designated, so moving the last copy into the deck never exports or
  // submits a second card.
  const poolNames = useMemo(() => pool.map((card) => card.name), [pool]);
  const backingKey = useMemo(
    () => JSON.stringify([selectedCompanion, poolNames, mainDeckNames]),
    [selectedCompanion, poolNames, mainDeckNames],
  );
  const [backing, setBacking] = useState<{ key: string; backed: boolean } | null>(null);
  useEffect(() => {
    // The key carries every input by value, so a re-render handing this hook
    // equal-content arrays does not re-ask the engine.
    const [designated, pooled, deck] = JSON.parse(backingKey) as [string | null, string[], string[]];
    if (!designated) return;
    let cancelled = false;
    companionHasDraftedCopyOutsideDeck(pooled, deck, designated)
      .then((backed) => {
        if (!cancelled) setBacking({ key: backingKey, backed });
      })
      .catch(() => {
        // Unanswerable: stay unresolved. Submission is still gated by the engine.
        if (!cancelled) setBacking(null);
      });
    return () => {
      cancelled = true;
    };
  }, [backingKey]);
  const companionBacked: boolean | null = selectedCompanion && backing?.key === backingKey
    ? backing.backed
    : null;
  const companion = companionBacked === false ? null : selectedCompanion;

  const handleSetCompanion = useCallback((cardName: string) => {
    companionEditedLocally.current = true;
    setCompanion(cardName);
    onCompanionSelect?.(cardName);
  }, [onCompanionSelect]);

  const handleRemoveCompanion = useCallback(() => {
    companionEditedLocally.current = true;
    setCompanion(null);
  }, []);

  return {
    companion,
    companionBacked,
    companionCandidates,
    eligibilityFailed,
    handleSetCompanion,
    handleRemoveCompanion,
  };
}

interface LimitedCompanionPanelProps {
  companion: string | null;
  companionCandidates: string[];
  onSetCompanion: (cardName: string) => void;
  onRemoveCompanion: () => void;
  onCardHover?: (info: CardHoverInfo | null) => void;
  compatibilityReasons: string[];
  compatibilityPending: boolean;
  compatibilityUnavailable: boolean;
  isCompatible: boolean;
}

function LimitedCompanionPanel({
  companion,
  companionCandidates,
  onSetCompanion,
  onRemoveCompanion,
  onCardHover,
  compatibilityReasons,
  compatibilityPending,
  compatibilityUnavailable,
  isCompatible,
}: LimitedCompanionPanelProps) {
  const { t } = useTranslation("draft");
  const { t: tDeckBuilder } = useTranslation("deck-builder");

  if (companionCandidates.length === 0) return null;

  return (
    <section className="flex flex-col gap-2 rounded-xl border border-white/10 bg-white/5 p-3">
      <h4 className="text-xs font-semibold uppercase text-gray-400">
        {tDeckBuilder("commanderPanel.companion.heading")}
      </h4>

      {companion ? (
        <div className="space-y-2">
          <div
            onMouseEnter={() => onCardHover?.({ name: companion })}
            onMouseLeave={() => onCardHover?.(null)}
            className="flex items-center justify-between rounded bg-blue-900/30 px-2.5 py-1.5 ring-1 ring-blue-500/20"
          >
            <span className="text-sm font-medium text-blue-300">{companion}</span>
            <button
              type="button"
              onClick={onRemoveCompanion}
              className="min-h-11 px-2 text-xs text-red-400 hover:text-red-300 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-300"
            >
              {tDeckBuilder("commanderPanel.companion.remove")}
            </button>
          </div>

          {/* Visual indication for companion requirements */}
          {compatibilityPending ? (
            <p className="text-xs text-white/50">{t("limitedDeck.compatibilityPending")}</p>
          ) : compatibilityUnavailable ? (
            <p role="alert" className="text-xs text-amber-300/80">
              {t("limitedDeck.compatibilityUnavailable")}
            </p>
          ) : isCompatible ? (
            <div className="flex items-center gap-1.5 rounded border border-emerald-500/30 bg-emerald-950/40 px-2.5 py-1 text-xs text-emerald-400">
              <span className="font-bold">✓</span>
              <span>{t("limitedDeck.companionMet")}</span>
            </div>
          ) : (
            <div className="space-y-1 rounded border border-amber-500/30 bg-amber-950/40 px-2.5 py-1.5 text-xs text-amber-300">
              <div className="flex items-center gap-1.5 font-medium">
                <span className="font-bold">⚠</span>
                <span>{t("limitedDeck.companionUnmet")}</span>
              </div>
              {compatibilityReasons.length > 0 && (
                <ul className="list-inside list-disc space-y-0.5 text-[11px] text-amber-200/80">
                  {compatibilityReasons.map((reason) => (
                    <li key={reason}>{reason}</li>
                  ))}
                </ul>
              )}
            </div>
          )}
        </div>
      ) : (
        <div className="space-y-2">
          <p className="text-xs text-gray-400">
            {tDeckBuilder("commanderPanel.companion.noCompanion")}
          </p>
          <div className="space-y-1">
            <span className="text-[10px] text-gray-500">{t("limitedDeck.setCompanion")}:</span>
            {companionCandidates.map((name) => (
              <button
                key={name}
                type="button"
                onClick={() => onSetCompanion(name)}
                onMouseEnter={() => onCardHover?.({ name })}
                onMouseLeave={() => onCardHover?.(null)}
                className="block min-h-11 w-full truncate rounded bg-blue-800/40 px-2 py-1 text-left text-xs text-blue-300 hover:bg-blue-700/40 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-300"
              >
                {name}
              </button>
            ))}
          </div>
        </div>
      )}
    </section>
  );
}

type DraftDeckCompatibilityState =
  | { key: string; status: "pending" }
  | { key: string; status: "resolved"; result: DeckCompatibilityResult }
  | { key: string; status: "error" };

function useCommanderDraftCompatibility({
  enforceCompatibility,
  selectedFormat,
  draftSetCodes,
  main,
  commanders,
  companion = null,
  minDeckSize,
}: {
  enforceCompatibility: boolean;
  selectedFormat: GameFormat | null;
  draftSetCodes: readonly string[];
  main: DeckEntry[];
  commanders: string[];
  companion?: string | null;
  /** The draft session's resolved minimum deck size (CR 100.2b + CR 702.139b). */
  minDeckSize?: number | null;
}) {
  const request = useMemo<ParsedDeck>(() => ({
    main,
    sideboard: [],
    commander: commanders,
    companion: companion ?? undefined,
  }), [main, commanders, companion]);
  const key = useMemo(() => JSON.stringify({
    enforceCompatibility,
    selectedFormat,
    draftSetCodes,
    main,
    sideboard: [],
    commander: commanders,
    planarDeck: [],
    schemeDeck: [],
    signatureSpell: [],
    companion: companion ? [companion] : [],
    minDeckSize: minDeckSize ?? null,
  }), [enforceCompatibility, selectedFormat, draftSetCodes, main, commanders, companion, minDeckSize]);
  const [state, setState] = useState<DraftDeckCompatibilityState | null>(null);
  const generationRef = useRef(0);

  useEffect(() => {
    const generation = ++generationRef.current;
    setState({ key, status: "pending" });
    evaluateDeckCompatibility(request, {
      selectedFormat,
      draftSetCodes,
      minDeckSize,
    })
      .then((result) => {
        if (generation === generationRef.current) {
          setState({ key, status: "resolved", result });
        }
      })
      .catch(() => {
        if (generation === generationRef.current) setState({ key, status: "error" });
      });
    // `enforceCompatibility`, `draftSetCodes`, `selectedFormat`, and `minDeckSize` are deliberately absent from this
    // dependency array: all of them ride in the `key` memo above, whose value is a
    // JSON.stringify string, and React compares dependencies with Object.is,
    // which is by value for strings — so a re-render handing this hook a
    // different array of equal content does not re-fire the evaluator while
    // one of different content does. The exhaustive-deps warning naming them
    // is expected; do NOT silence it by adding them. `cd client && npx
    // eslint src/components/draft/LimitedDeckBuilder.tsx` prints that warning,
    // and `cd client && npx vitest run --coverage.enabled=false
    // src/components/draft/__tests__/LimitedDeckBuilder.test.tsx` covers both
    // re-render directions.
  }, [key, request]);

  const currentState = state?.key === key ? state : null;
  const result = currentState?.status === "resolved" ? currentState.result : null;
  return {
    compatible: !enforceCompatibility || result?.selected_format_compatible === true,
    reasons: result?.selected_format_reasons ?? [],
    pending: currentState === null || currentState.status === "pending",
    unavailable: currentState?.status === "error"
      || (currentState?.status === "resolved" && result?.selected_format_compatible == null),
    colorDistribution: result?.color_distribution ?? [],
    commanderColorIdentity: result?.commander_color_identity ?? [],
  };
}

/** The same drafted copies, in the same order: the pool a workspace's placements refer to. */
function sameDraftedPool(left: readonly DraftCardInstance[], right: readonly DraftCardInstance[]): boolean {
  return left === right
    || (left.length === right.length && left.every((card, index) => card.instance_id === right[index]!.instance_id));
}

/** One readiness verdict, read by every deck status and every Submit control. */
interface DeckReadiness {
  ready: boolean;
  label: string;
}

// ── Main component ──────────────────────────────────────────────────────

interface LimitedDeckBuilderProps {
  submissionError?: string | null;
  showSuggestions?: boolean;
  local: WorkspaceDeckBuilderController;
  responsiveLayout?: ResponsiveDraftLayout;
  responsiveHeightMode?: "viewport" | "container";
}

// Local (Quick/Cube/Sealed) deckbuilding drives one authoritative workspace
// instance. The store owns all mutation and identity; this controller only
// forwards intent and the derived board back to the store.
interface WorkspaceDeckBuilderControllerBase {
  view: DraftPlayerView;
  workspace: DraftWorkspaceState;
  preferences: DraftWorkspacePreferences;
  interactionLocked: boolean;
  /** The owner's current workspace, read before a re-sort commits its layout. */
  readLatestWorkspace?(): WorkspaceOrderingSnapshot | undefined;
  onWorkspaceChange: (next: DraftWorkspaceState, baseline?: WorkspaceEditBaseline) => void | boolean;
  onPreferencesChange: (next: DraftWorkspacePreferences) => void;
  onSubmitDeck: (commanders?: string[], companion?: string | null) => void | Promise<void>;
  /**
   * CR 702.139a: the companion this player's last accepted submission
   * designated, when the builder reopens a submitted deck (between rounds).
   * The builder starts from it; only its remove control submits no companion.
   */
  initialCompanion?: string | null;
  onCardHover?: (info: CardHoverInfo | null) => void;
  /**
   * How this deck's submission registers -- by exact drafted copy (the
   * default) or by name -- and so what its exported sideboard is (CR 100.4b).
   */
  registrationRoute?: DeckRegistrationRoute;
}

export type LocalDeckBuilderController = WorkspaceDeckBuilderControllerBase & {
  capabilities?: { kind: "editable-pool"; suggestions: boolean };
  /**
   * Install Clear's result, or its Undo, against `baseline`. Returns the
   * workspace the store actually installed (after its own reconciliation), or
   * `null` when the store refused the change.
   */
  onWorkspaceTransaction: (
    next: DraftWorkspaceState,
    baseline: WorkspaceEditBaseline,
  ) => DraftWorkspaceState | null;
  /** Add one copy of an authorized name; `false` reports that the store refused it. */
  onAddBasicLand: (name: string, stack?: Pick<DraftCardPlacement, "row" | "column">) => boolean | void;
  onRemoveBasicLand: (name: string) => void;
  /**
   * Replace the Deck with the engine's suggestion, seated by `arrange` as it is
   * installed. Resolves to that commit, or `undefined` when nothing was installed.
   */
  onAutoSuggestDeck?: (arrange: WorkspaceArrangement) => Promise<WorkspaceCommit | undefined>;
  onAutoSuggestLands?: () => void | Promise<void>;
  /** Set while a submitted deck is reopened: leave it as it was submitted. */
  onKeepSubmittedDeck?: () => void;
};

export type WorkspaceDeckBuilderController = LocalDeckBuilderController
  | (WorkspaceDeckBuilderControllerBase & {
      capabilities: { kind: "fixed-pool" };
    });

function isEditableWorkspaceController(
  controller: WorkspaceDeckBuilderController,
): controller is LocalDeckBuilderController {
  return controller.capabilities?.kind !== "fixed-pool";
}

export function LimitedDeckBuilder({
  local, submissionError = null, showSuggestions = true,
  responsiveLayout = "desktop", responsiveHeightMode = "viewport",
}: LimitedDeckBuilderProps) {
  return (
    <WorkspaceDeckBuilder
      controller={local}
      submissionError={submissionError}
      showSuggestions={showSuggestions}
      responsiveLayout={responsiveLayout}
      responsiveHeightMode={responsiveHeightMode}
    />
  );
}

function WorkspaceDeckBuilder({
  controller,
  submissionError,
  showSuggestions,
  responsiveLayout,
  responsiveHeightMode,
}: {
  controller: WorkspaceDeckBuilderController;
  submissionError: string | null;
  showSuggestions: boolean;
  responsiveLayout: ResponsiveDraftLayout;
  responsiveHeightMode: "viewport" | "container";
}) {
  const { t } = useTranslation("draft");
  const { t: tDeckBuilder } = useTranslation("deck-builder");
  const draftCardPreviewMode = usePreferencesStore((s) => s.draftCardPreviewMode);
  const {
    view,
    workspace,
    preferences,
    interactionLocked,
    onWorkspaceChange,
    onPreferencesChange,
    onSubmitDeck,
    onCardHover,
  } = controller;
  const editableController = isEditableWorkspaceController(controller) ? controller : null;
  const poolChangesEnabled = editableController !== null;
  // CR 702.139a: a companion is designated at deck construction. The fixed-pool
  // (between-games) editor submits only the main/sideboard partitions, so a
  // designation made there could never reach the engine; it offers no control.
  const companionDesignationEnabled = editableController !== null;
  const suggestionsEnabled = showSuggestions && editableController !== null
    && (editableController.capabilities?.suggestions ?? true);

  const [hoveredCard, setHoveredCard] = useState<CardHoverInfo | null>(null);
  // The Inspector keeps the last card hovered or focused, so it never blinks
  // empty while the pointer crosses the gap between two cards.
  const [inspectedCard, setInspectedCard] = useState<CardHoverInfo | null>(null);
  const [inspectorTab, setInspectorTab] = useState<"deck" | "stats">("deck");
  const inspectorTabsId = useId();
  const [drawerOpen, setDrawerOpen] = useState(false);
  // The Settings popup, opened at its Deck builder section from a layout control.
  const [layoutSettingsOpen, setLayoutSettingsOpen] = useState(false);
  const [draftLogOpen, setDraftLogOpen] = useState(false);
  const draftLogOpenerRef = useRef<HTMLButtonElement | null>(null);
  // Whichever Settings button the builder shows: focus returns there when the
  // popup closes, even after a layout chosen in it moved the button.
  const layoutSettingsButtonRef = useRef<HTMLButtonElement | null>(null);
  const drawerId = useId();
  const drawerToggleRef = useRef<HTMLButtonElement>(null);
  const builderRootRef = useRef<HTMLDivElement>(null);
  // A copy a keyboard move sent into a Deck no board shows, waiting for the
  // engine's listing of this workspace to name its row.
  const [deckFocusRequest, setDeckFocusRequest] = useState<string | null>(null);
  const [localSubmissionError, setLocalSubmissionError] = useState<string | null>(null);
  const [isSubmitting, setIsSubmitting] = useState(false);
  const [snowCovered, setSnowCovered] = useState(false);
  /** Reported when the store refuses a live addition from the Lands dialog. */
  const [pickerNotice, setPickerNotice] = useState<"refused" | null>(null);

  interface WorkspaceUndoEntry {
    /** What the entry undoes; Clear also reports the copies it moved. */
    action: { kind: "clear"; returned: number; removed: number } | { kind: "suggest" };
    before: DraftWorkspaceState;
    /** The workspace the store actually installed. */
    after: DraftWorkspaceState;
    view: DraftPlayerView;
    preferences: DraftWorkspacePreferences;
    /** CR 903.3: the ordered designation the deck change pruned. */
    commanders: readonly string[];
    commanderRevision: number;
  }
  const [undoEntry, setUndoEntry] = useState<WorkspaceUndoEntry | null>(null);
  // Undo stands while the workspace is the one Clear or Suggest Deck left, for
  // the same drafted pool and board arrangement -- not the same view or
  // preferences object: a pod re-broadcasts fresh views (another seat
  // reconnecting, say) and a display choice (hiding the Pool) moves no card.
  // Undo itself is checked against the view the store holds now.
  const undoAccepted = undoEntry !== null && sameDraftedPool(undoEntry.view.pool, view.pool)
    && sameBoardArrangement(undoEntry.preferences, preferences) && workspaceStatesEqual(undoEntry.after, workspace);
  useEffect(() => {
    if (undoEntry !== null && !undoAccepted) setUndoEntry(null);
  }, [undoAccepted, undoEntry]);
  // The boards a suggestion lands on, read when the store installs it rather
  // than when it was asked for.
  const latestPreferencesRef = useRef(preferences);
  latestPreferencesRef.current = preferences;

  // A re-sort rebuilt from the store's latest state brings that state's identity.
  const handleWorkspaceChange = useCallback((next: DraftWorkspaceState, baseline?: WorkspaceEditBaseline) => {
    const accepted = onWorkspaceChange(next, baseline ?? { view, workspace });
    if (accepted !== false && next !== workspace) setUndoEntry(null);
    return accepted;
  }, [onWorkspaceChange, view, workspace]);

  const pool = view.pool;
  // Deck status, curve, land controls and validation all read the one
  // authoritative instance workspace — never a separate name-count facade.
  const deckCards = useMemo(
    () => pool.filter((card) => workspace.placements[card.instance_id]?.zone === "deck"),
    [pool, workspace],
  );
  const deckVirtualBasics = useMemo(
    () => workspace.virtualBasics.filter(
      (card) => workspace.placements[card.instanceId]?.zone === "deck",
    ),
    [workspace],
  );
  // Sample-hand copies are projected by the engine in `analyze_workspace_deck`
  // (`currentDeckAnalysis.sample_deck`), never assembled in React.
  const deckNames = useMemo(() => projectDeckNames(workspace, pool), [workspace, pool]);
  const commanderDeckEntries = useMemo(() => countProjectedNames(deckNames), [deckNames]);
  const commandersRequired = view.commanders_required;
  const deckFormat = commandersRequired > 0 ? "CommanderDraft" : null;
  const deckFormatConfig = deckFormat ? formatMetadata(deckFormat)?.default_config : undefined;
  const designationRequired = commandersRequired > 0;
  const draftSetCodes = useMemo(() => view.draft_set_codes ?? [], [view.draft_set_codes]);
  const fillers = useMemo(
    () => view.grantable_commander_fillers ?? [],
    [view.grantable_commander_fillers],
  );
  const {
    commanders,
    eligibilityFailed,
    commanderCandidateNames,
    handleSetCommander,
    handleRemoveCommander,
    userRevision: commanderUserRevision,
    restoreDesignation,
    designationSatisfied,
  } = useCommanderDesignation({
    commandersRequired,
    deckFormat,
    deckEntries: commanderDeckEntries,
    draftSetCodes,
  });
  // Undo comes from the commit the store reports, never from watching the
  // workspace: only the suggestion itself can be undone as one. A refused or
  // no-op suggestion reports none and leaves any prior Undo available.
  const handleSuggestDeck = async () => {
    if (!editableController?.onAutoSuggestDeck || interactionLocked) return;
    const designation = { commanders: [...commanders], commanderRevision: commanderUserRevision() };
    let arrangedFor = preferences;
    let commit: WorkspaceCommit | undefined;
    try {
      commit = await editableController.onAutoSuggestDeck((next, { pool: drafted, pool_groups: groups }) => {
        arrangedFor = latestPreferencesRef.current;
        return normalizeWorkspaceForBoardGeometry(next, drafted, groups, arrangedFor);
      });
    } catch {
      return;
    }
    if (commit === undefined) return;
    setUndoEntry({
      action: { kind: "suggest" },
      before: commit.before,
      after: commit.installed,
      view,
      preferences: arrangedFor,
      ...designation,
    });
  };
  // A land suggestion retires Undo only by installing a changed workspace;
  // a refused or no-op suggestion leaves it available.
  const handleSuggestLands = () => {
    void editableController?.onAutoSuggestLands?.();
  };
  const handleCompanionSelectInWorkspace = useCallback((cardName: string) => {
    // CR 100.4b: the designation is a pool card outside the main deck. Move a
    // deck copy to the sideboard only when no copy is already outside the deck.
    const copyOutsideDeck = pool.some(
      (card) => card.name === cardName && workspace.placements[card.instance_id]?.zone !== "deck",
    );
    if (copyOutsideDeck) return;
    const deckInstance = pool.find(
      (card) => card.name === cardName && workspace.placements[card.instance_id]?.zone === "deck",
    );
    if (deckInstance) {
      const accepted = onWorkspaceChange({
        ...workspace,
        placements: {
          ...workspace.placements,
          [deckInstance.instance_id]: {
            ...workspace.placements[deckInstance.instance_id],
            zone: "sideboard",
          },
        },
      });
      if (accepted !== false) setUndoEntry(null);
    }
  }, [pool, workspace, onWorkspaceChange]);

  const {
    companion,
    companionBacked,
    companionCandidates,
    handleSetCompanion,
    handleRemoveCompanion,
  } = useLimitedCompanion({
    pool,
    mainDeckNames: deckNames,
    initialCompanion: companionDesignationEnabled ? controller.initialCompanion : null,
    onCompanionSelect: handleCompanionSelectInWorkspace,
  });
  const effectiveFormat: GameFormat | null = commandersRequired > 0
    ? "CommanderDraft"
    : (companion ? "Limited" : null);
  const enforceCompatibility = designationRequired || companion !== null;

  // Use the same deck projection and companion handling as draft autosave.
  // CR 100.4b: before a match the sideboard is the registration's, as the
  // engine resolves it for this deck's route (never an addition staged in the
  // Pool; on a names route an added copy counts for its drafted twin); while
  // the engine is not prepared the export carries the main deck alone. In a
  // Bo3 match's sideboarding every added copy was registered, so a sided-out
  // one stays in the sideboard.
  const exportableDeck = useMemo(
    () => netCompanionFromPoolSideboard(
      draftSubmissionToParsedDeck(
        poolChangesEnabled
          ? projectWorkspaceRegistration(workspace, pool, controller.registrationRoute ?? "exact-copies")
            ?? { mainDeck: projectDeckNames(workspace, pool), sideboard: [] }
          : projectWorkspacePartition(workspace, pool),
        commandersRequired > 0 ? commanders : [],
        // CR 100.4b: exported only while an actual outside-the-deck copy backs
        // it, so one drafted card never exports as two.
        companionBacked === true ? companion : null,
      ),
      effectiveFormat ?? "Limited",
    ),
    [workspace, pool, poolChangesEnabled, controller.registrationRoute, commandersRequired, commanders, companion,
      companionBacked, effectiveFormat],
  );
  const compatibility = useCommanderDraftCompatibility({
    enforceCompatibility,
    selectedFormat: effectiveFormat,
    draftSetCodes,
    main: commanderDeckEntries,
    commanders,
    companion,
    // CR 100.2b + CR 702.139b: only a companion's condition reads the minimum.
    minDeckSize: companion ? view.min_deck_size : undefined,
  });
  const { cardDataCache } = useDeckCardData(
    commanderDeckEntries.map((entry) => entry.name),
  );
  const colorDistribution = compatibility.colorDistribution;
  // One engine reading of the projected Deck feeds every status, curve and
  // statistics display, and Clear.
  const {
    current: deckAnalysisState,
    display: displayedAnalysisState,
    retry: retryDeckAnalysis,
  } = useWorkspaceDeckAnalysis(view, workspace);
  // Actions (Clear, the picker) read only the answer for THIS workspace.
  const deckAnalysis = deckAnalysisState.status === "resolved" ? deckAnalysisState.analysis : null;
  // Displays read the latest answer, which is this workspace's once it arrives.
  const displayedAnalysis = displayedAnalysisState.status === "resolved" ? displayedAnalysisState.analysis : null;
  const deckStatistics = displayedAnalysis?.statistics ?? null;
  // The status breakdown sits beside the LIVE card count, so it reads only the
  // answer for this exact workspace: a previous snapshot's land count against
  // the current total could read as a negative spell count. While the current
  // answer is pending the breakdown is withheld.
  const currentStatistics = deckAnalysis?.statistics ?? null;
  const deckBreakdown = currentStatistics === null
    ? undefined
    : { spells: currentStatistics.spells, lands: currentStatistics.lands };
  const cardDataFailed = deckAnalysisState.status === "error";
  const statisticsLabel = displayedAnalysisState.status === "pending"
    ? t("limitedDeck.statisticsPending")
    : displayedAnalysisState.status === "error"
      ? t("limitedDeck.cardDataUnavailable")
      : t("limitedDeck.statisticsUnavailable");
  // Shown wherever a control waits on the card data that failed to load.
  const cardDataNotice = cardDataFailed && (
    <p role="alert" data-card-data-unavailable className="flex flex-wrap items-center gap-2 text-xs text-amber-300/80">
      {t("limitedDeck.cardDataUnavailable")}
      <button type="button" onClick={retryDeckAnalysis}
        className={menuButtonClass({ tone: "neutral", size: "xs" })}
      >{t("limitedDeck.retryCardData")}</button>
    </p>
  );
  // The engine's addition capabilities for the installed workspace. Absent
  // only while the draft engine is unprepared, when every virtual copy stays
  // put and nothing can be added.
  const workspacePolicy = useMemo(() => resolveDraftWorkspacePolicy(workspace, view), [workspace, view]);
  const deckOnlyIds = useMemo<ReadonlySet<string>>(
    () => new Set(workspacePolicy?.virtual_deck_only_ids
      ?? workspace.virtualBasics.map(({ instanceId }) => instanceId)),
    [workspacePolicy, workspace],
  );
  const additionCapacity = (name: string) => workspaceAdditionCapacity(workspacePolicy, name);
  const minDeckSize = view.min_deck_size ?? 40;
  // CR 100.2b + CR 903.3: the minimum first, then the designation, then the
  // selected format's compatibility -- the order the phone dock always used.
  const readiness: DeckReadiness = deckNames.length < minDeckSize
    ? { ready: false, label: t("limitedDeck.moreNeeded", { count: minDeckSize - deckNames.length }) }
    : !designationSatisfied
      ? { ready: false, label: t("limitedDeck.commanderRequired") }
      : !compatibility.compatible
        ? {
            ready: false,
            label: compatibility.reasons[0] ?? t(compatibility.pending
              ? "limitedDeck.compatibilityPending"
              : "limitedDeck.compatibilityUnavailable"),
          }
        : { ready: true, label: t("limitedDeck.readyToSubmit") };
  const deckValid = readiness.ready;
  const phoneLayout = responsiveLayout === "phone-portrait" || responsiveLayout === "phone-landscape";
  const tabletLayout = responsiveLayout === "tablet-portrait" || responsiveLayout === "tablet-landscape";
  const tabletLandscapeLayout = responsiveLayout === "tablet-landscape";
  const builderLayout = resolveDraftBuilderLayout(preferences.builderLayout, responsiveLayout, poolChangesEnabled);
  const inspectorLayout = builderLayout === "inspector";
  const phoneDrawer = resolveDraftPhoneBuilderLayout(preferences.phoneBuilderLayout, responsiveLayout, poolChangesEnabled)
    === "drawer";

  const displayedSubmissionError = submissionError ?? localSubmissionError;
  const dragController = useDraftWorkspaceDrag({
    enabled: !interactionLocked,
    retainLastValidWorkspaceTarget: true,
    readPickInteraction: () => DECKBUILDING_INTERACTION,
    subscribePickInteraction: () => () => {},
    onDrop: (request) => ({
      requestToken: request.requestToken,
      interactionGeneration: request.interactionGeneration,
      outcome: Promise.resolve({ status: "rejected", reason: "invalid-request" }),
    }),
    resolveCollapsedSideboardColumn: (instanceId) => Math.min(
      preferences.sideboard.columnCount - 1,
      Math.max(0, workspace.placements[instanceId]?.column ?? 0),
    ),
  });

  useEffect(() => {
    setLocalSubmissionError(null);
  }, [workspace]);

  const handleHover = (info: CardHoverInfo | null) => {
    setHoveredCard(info);
    if (info !== null) setInspectedCard(info);
    onCardHover?.(info);
  };

  const handleSubmit = async () => {
    if (isSubmitting || interactionLocked || !deckValid) return;
    setLocalSubmissionError(null);
    setIsSubmitting(true);
    try {
      const designatedCommanders = commandersRequired > 0 ? commanders : [];
      if (companion) {
        await onSubmitDeck(designatedCommanders, companion);
      } else {
        await onSubmitDeck(designatedCommanders);
      }
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      setLocalSubmissionError(message || t("limitedDeck.submitFailed"));
    } finally {
      setIsSubmitting(false);
    }
  };

  // The picker's rows: every name the event authorizes, then the Deck's other
  // basics (CR 205.4c), which can be returned to the Pool but not added to. A
  // basic land sits in the snow or the ordinary partition by its Snow
  // supertype; any other addition (a custom spell, a nonbasic land, an unknown
  // name) is listed under both.
  const additionsByName = new Map((displayedAnalysis?.additions ?? []).map((addition) => [addition.name, addition]));
  const landRows = displayedAnalysis?.sections.find((section) => section.kind === "lands")?.rows ?? [];
  const phoneBasicCounts = new Map(landRows.filter((row) => row.land_kind === "basic").map((row) => [row.name, row.count]));
  // The live counts are the policy's, so they never wait on card data. It reads
  // each drafted copy's engine-owned `land_kind` (CR 205.4c), the installed card
  // database when loaded, and the printed-name fallback.
  const deckCounts = new Map((workspacePolicy?.deck_counts ?? []).map((entry) => [entry.name, entry]));
  const addableNames = [...new Set(view.addable_cards)];
  const pickerNames = [...new Set([
    ...addableNames,
    ...[...deckCounts.values()]
      .filter(({ name, land_kind }) => land_kind === "basic" || phoneBasicCounts.has(name))
      .map(({ name }) => name),
  ])];
  const pickerCount = (name: string) => workspacePolicy === null ? null : deckCounts.get(name)?.count ?? 0;
  // Authorization and capacity come from the stateless policy, so the picker
  // adds with or without card data. Only its presentation needs the engine's
  // classification: until it arrives (or if card data fails to load) the snow
  // partition is not drawn and every authorized name is listed together.
  const classified = displayedAnalysis !== null;
  const hasSnow = addableNames.some((name) => {
    const addition = additionsByName.get(name);
    return addition?.basic_land === true && addition.snow === true;
  });
  const showSnow = hasSnow && snowCovered;
  // A row with copies already in the Deck stays listed across the snow filter,
  // so existing Deck copies are always visible and decrementable.
  const visiblePickerNames = pickerNames.filter((name) => {
    const addition = additionsByName.get(name);
    return deckCounts.has(name)
      || addition?.basic_land !== true || (addition.snow === true) === showSnow;
  });
  // "Add Lands" only once the engine has confirmed every authorized choice is a
  // land; while classification is pending, failed or unresolved for any name,
  // the picker may be adding a spell, so it says "Add Cards".
  const offersNonlands = addableNames.some((name) => additionsByName.get(name)?.land !== true);
  const pickerLabel = offersNonlands ? t("limitedDeck.addCards") : t("limitedDeck.addLands");
  const landColor = (name: string) => LAND_COLOR_CLASSES[name.replace(/^Snow-Covered /, "")] ?? "bg-neutral-300";
  const rowManaColorIndices = (name: string): number[] => {
    const manaColors = additionsByName.get(name)?.mana_colors
      ?? landRows.find((row) => row.name === name)?.mana_colors;
    if (!manaColors) return [];
    return manaColors.flatMap((produces, index) => (produces ? [index] : []));
  };
  // Colored mana pip totals sit beside live Deck counts, so they read only the
  // current workspace's analysis (`currentStatistics`), never a stale snapshot
  // while the next answer is loading.
  const rowPips = (name: string): ManaPip[] | null => {
    if (currentStatistics === null) return null;
    const indices = rowManaColorIndices(name);
    if (indices.length === 0) return null;
    return indices.map((index) => ({
      index,
      count: currentStatistics.color_pips[index] ?? 0,
    }));
  };
  const hasColoredManaRows = visiblePickerNames.some((name) => rowManaColorIndices(name).length > 0);
  const pipsPending = classified && deckAnalysisState.status === "pending" && hasColoredManaRows;
  const showDialogPips = hasColoredManaRows && (currentStatistics !== null || pipsPending);
  // The picker, rail steppers and commander filler controls add through the
  // same store operation. Only board geometry can clamp the engine's destination.
  const addCard = (controller: LocalDeckBuilderController, name: string) => {
    const stack = preferences.deck.sort === "cmc"
      ? additionsByName.get(name)?.spell_stack : null;
    if (!stack) return controller.onAddBasicLand(name);
    return controller.onAddBasicLand(name, {
      row: preferences.deck.rows === "one" ? 0 : stack.row,
      column: manaValueColumn(stack.column, preferences.deck.columnCount),
    });
  };
  // Removes a virtual addition in the Deck before returning a drafted physical
  // copy to the Pool.
  const removeCard = (controller: LocalDeckBuilderController, name: string) => {
    if (deckVirtualBasics.some((card) => card.name === name)) {
      controller.onRemoveBasicLand(name);
      return;
    }
    const physical = deckCards.find((card) => card.name === name);
    if (physical) handleWorkspaceChange(activateWorkspaceInstance(
      workspace, pool, view.pool_groups, preferences, physical.instance_id,
    ));
  };

  const basicLandIds = new Set(displayedAnalysis?.basic_land_ids ?? []);
  const basicLandCount = displayedAnalysis?.basic_land_count ?? 0;
  // One stepper per basic: adds an authorized copy, and removes an added copy
  // before returning a drafted one to the Pool.
  const basicLandRow = (name: string, controller: LocalDeckBuilderController) => (
    <LandRow key={name} name={name} colorClass={landColor(name)} count={phoneBasicCounts.get(name) ?? 0}
      locked={interactionLocked}
      incrementDisabled={additionCapacity(name) <= 0}
      onIncrement={() => addCard(controller, name)}
      onDecrement={() => removeCard(controller, name)}
    />
  );
  const phoneDeckSection = editableController && phoneBasicCounts.size > 0 && (
    <section className="space-y-2 border-t border-white/10 p-3">
      <h3 className="text-xs font-semibold">{t("limitedDeck.basicLandsCount", { count: basicLandCount })}</h3>
      {[...phoneBasicCounts.keys()].map((name) => basicLandRow(name, editableController))}
    </section>
  );
  // The Deck's lands by the engine's classification (CR 205.2b: whatever their
  // other card types). The Stacks layout shows them in its rail, not its stacks.
  const deckLandIds = new Set(displayedAnalysis?.land_ids ?? []);
  // The engine's authorized basics, so each has a stepper even at zero copies;
  // snow basics join once the Deck holds one (the Add Lands picker offers them).
  const stepperBasicNames = [...new Set([
    ...addableNames.filter((name) => {
      const addition = additionsByName.get(name);
      return addition?.basic_land === true && addition.snow !== true;
    }),
    ...phoneBasicCounts.keys(),
  ])];
  // The Deck's rows, sections and counts exactly as the engine lists them
  // (`analyze_workspace_deck`): every layout that lists the Deck -- List,
  // Inspector, the Stacks rail's lands and the phone Drawer -- renders these.
  const poolById = new Map(pool.map((card) => [card.instance_id, card]));
  const deckTextRow = (row: DraftWorkspaceDeckRow, section: DraftWorkspaceDeckSectionKind): DeckTextListRow => {
    // A click takes the last copy still in the Deck: an addition before a drafted copy.
    const instanceId = [...row.instance_ids].reverse().find((id) => workspace.placements[id]?.zone === "deck")
      ?? row.instance_ids[row.instance_ids.length - 1];
    const virtual = !poolById.has(instanceId);
    const printed = row.instance_ids.map((id) => poolById.get(id)).find((card) => card !== undefined);
    const { colors } = row;
    return {
      key: `${section}:${row.name}`,
      name: row.name,
      count: row.count,
      instanceIds: row.instance_ids,
      colorClass: colors.length > 1 ? "bg-amber-400" : COLOR_BAR_CLASSES[colors[0] ?? ""] ?? "bg-slate-500",
      manaCost: cardDataCache.get(row.name)?.mana_cost,
      preview: {
        name: row.name,
        sourcePrinting: printed === undefined
          ? undefined
          : { setCode: printed.set_code, collectorNumber: printed.collector_number },
      },
      actionLabel: virtual
        ? t("limitedDeck.removeCard", { name: row.name })
        : t("workspace.card.moveToZone", { card: row.name, zone: t("workspace.zone.sideboard") }),
      onActivate: () => {
        if (workspace.placements[instanceId]?.zone !== "deck") return;
        handleWorkspaceChange(activateWorkspaceInstance(
          workspace, pool, view.pool_groups, preferences, instanceId,
        ));
      },
    };
  };
  const deckSections = displayedAnalysis?.sections ?? [];
  const deckListSections: DeckTextListSection[] = deckSections.map((section) => ({
    key: section.kind,
    label: t(DECK_SECTION_LABEL_KEYS[section.kind]),
    count: section.count,
    rows: section.rows.map((row) => deckTextRow(row, section.kind)),
  }));
  // The Stacks rail's other lands: the engine's land rows that are not basics,
  // which have their own steppers.
  const otherLandRows = landRows.filter((row) => row.land_kind === "nonbasic");
  // Focus for a copy moved into the Deck by keyboard where no board shows it: a
  // closed Drawer's toggle at once; otherwise, once the engine has listed this
  // workspace, the row that holds the copy, else (a basic in the Stacks rail)
  // its land control.
  const requestDeckFocus = (instanceId: string) => {
    if (phoneDrawer && !drawerOpen) {
      drawerToggleRef.current?.focus();
      return;
    }
    if (inspectorLayout) setInspectorTab("deck");
    setDeckFocusRequest(instanceId);
  };
  useLayoutEffect(() => {
    if (deckFocusRequest === null || deckAnalysis === null) return;
    const root = builderRootRef.current;
    const row = [...root?.querySelectorAll<HTMLElement>("[data-deck-row-instance-ids]") ?? []]
      .find((element) => element.dataset.deckRowInstanceIds?.split(" ").includes(deckFocusRequest));
    const name = deckAnalysis.sections
      .flatMap((section) => section.rows)
      .find((candidate) => candidate.instance_ids.includes(deckFocusRequest))?.name;
    const landControl = [...root?.querySelectorAll<HTMLElement>("[data-land-row]") ?? []]
      .find((element) => element.dataset.landRow === name)
      ?.querySelector<HTMLElement>("button:not(:disabled)");
    (row ?? landControl)?.focus();
    setDeckFocusRequest(null);
  }, [deckAnalysis, deckFocusRequest]);
  const otherLandsSection: DeckTextListSection = {
    key: "other-lands",
    label: t("workspace.stacks.otherLands"),
    rows: otherLandRows.map((row) => deckTextRow(row, "lands")),
  };
  // Clear acts only on the engine's classification of THIS workspace; while it
  // is pending (or unavailable) Clear waits rather than guessing.
  const canClear = deckAnalysis !== null && (
    deckAnalysis.nonbasic_physical_deck_ids.length > 0 || deckAnalysis.removable_virtual_ids.length > 0
  );
  const clearControl = editableController && (
    <button type="button" disabled={interactionLocked || !canClear}
      className={menuButtonClass({ tone: "neutral", size: "xs", className: phoneLayout ? "min-h-11" : undefined })}
      onClick={() => {
        if (deckAnalysis === null) return;
        const { workspace: next, returned, removed } = clearWorkspaceDeck(
          workspace, pool, view.pool_groups, preferences, deckAnalysis,
        );
        if (next === workspace) return;
        const after = normalizeWorkspaceForBoardGeometry(next, pool, view.pool_groups, preferences);
        const installed = editableController.onWorkspaceTransaction(after, { view, workspace });
        if (installed === null) return;
        setUndoEntry({
          action: { kind: "clear", returned, removed },
          before: workspace,
          after: installed,
          view,
          preferences,
          commanders: [...commanders],
          commanderRevision: commanderUserRevision(),
        });
      }}
    >{t("limitedDeck.clearDeck")}</button>
  );
  const undoFeedback = undoAccepted && (
    <div role="status" className="flex flex-wrap items-center gap-2 text-xs text-fg-muted">
      {undoEntry.action.kind === "clear" ? (
        <>
          {undoEntry.action.returned > 0 && t("limitedDeck.returnedToPool", { count: undoEntry.action.returned })}
          {undoEntry.action.removed > 0 && t("limitedDeck.removedAdditions", { count: undoEntry.action.removed })}
        </>
      ) : (
        t("limitedDeck.deckSuggested")
      )}
      <button type="button" disabled={interactionLocked || editableController === null}
        className={menuButtonClass({ tone: "neutral", size: "xs" })}
        onClick={() => {
          if (editableController === null) return;
          const entry = undoEntry;
          const installed = editableController.onWorkspaceTransaction(entry.before, { view, workspace });
          // A refused Undo keeps its entry and the current designation.
          if (installed === null) return;
          // CR 903.3: the designation Clear or Suggest Deck pruned comes back
          // with the deck it designated -- unless the player has edited it since.
          if (entry.commanderRevision === commanderUserRevision()) {
            restoreDesignation(entry.commanders, projectDeckNames(installed, pool));
          }
          setUndoEntry(null);
        }}
      >{t("limitedDeck.undoClear")}</button>
    </div>
  );

  const landPicker = (label: string, compactTouchTarget = false) => poolChangesEnabled ? (
    <PopoverMenu
      ariaLabel={pickerLabel}
      variant="dialog"
      menuWidthPx={showDialogPips ? 320 : 288}
      renderTrigger={({ ref, open, toggle }) => (
        <button
          ref={ref}
          type="button"
          aria-expanded={open}
          disabled={interactionLocked}
          aria-haspopup="dialog"
          onClick={(event) => {
            setPickerNotice(null);
            toggle(event);
          }}
          className={menuButtonClass({
            tone: "neutral",
            size: "xs",
            className: compactTouchTarget ? "min-h-11" : undefined,
          })}
        >
          {label}
        </button>
      )}
    >
      {(close) => (
        <div className="p-4">
          {pickerNotice !== null && (
            <p role="status" data-picker-queue-notice className="mb-3 text-xs text-amber-300/80">
              {t("limitedDeck.addCardRefused")}
            </p>
          )}
          {!classified && !cardDataFailed && (
            <p role="status" data-picker-classification-pending className="mb-3 text-xs text-white/55">
              {t("limitedDeck.cardDetailsPending")}
            </p>
          )}
          {pipsPending && (
            <p role="status" data-picker-pips-pending className="mb-3 text-xs text-white/55">
              {t("limitedDeck.statisticsPending")}
            </p>
          )}
          {cardDataNotice && <div className="mb-3">{cardDataNotice}</div>}
          {showDialogPips && (
            <div className="mb-1.5 flex items-center gap-2 border-b border-white/10 pb-1 text-[0.68rem] font-semibold uppercase tracking-[0.12em] text-slate-500">
              <span className="flex-1" />
              <span className="w-10 shrink-0 text-right">{t("limitedDeck.pips")}</span>
              <span className="w-[74px] shrink-0 text-center">{t("limitedDeck.inDeck")}</span>
            </div>
          )}
          <div className="flex flex-col gap-2">
            {visiblePickerNames.map((name) => (
              <LandRow
                key={name}
                name={name}
                colorClass={landColor(name)}
                count={pickerCount(name)}
                pips={rowPips(name)}
                pipsPending={pipsPending}
                showPipsColumn={showDialogPips}
                locked={interactionLocked}
                incrementDisabled={additionCapacity(name) <= 0}
                onDecrement={() => {
                  if (editableController === null) return;
                  setPickerNotice(null);
                  removeCard(editableController, name);
                }}
                onIncrement={() => {
                  if (editableController === null) return;
                  if (addCard(editableController, name) === false) {
                    setPickerNotice("refused");
                  } else {
                    setPickerNotice(null);
                  }
                }}
              />
            ))}
          </div>
          {hasSnow && (
            <div className="mt-4 flex items-center justify-between gap-3">
              <label className="flex min-h-9 items-center gap-2 text-sm text-white/70">
                <input
                  type="checkbox"
                  checked={showSnow}
                  // A display filter only: cards already in the Deck stay listed
                  // under either partition so they can always be decremented.
                  onChange={(event) => setSnowCovered(event.target.checked)}
                  className="accent-jade"
                />
                {t("limitedDeck.snowCovered")}
              </label>
            </div>
          )}
          <button
            type="button"
            onClick={() => {
              setPickerNotice(null);
              close();
            }}
            className={menuButtonClass({
              tone: "neutral",
              size: "sm",
              className: "mt-3 w-full",
            })}
          >
            {t("limitedDeck.done")}
          </button>
        </div>
      )}
    </PopoverMenu>
  ) : null;

  const landControls = poolChangesEnabled ? (
    landPicker(pickerLabel, tabletLayout)
  ) : null;
  const autoLandsVisible = suggestionsEnabled && editableController?.onAutoSuggestLands !== undefined;
  const autoLandsControl = autoLandsVisible ? (
    <button
      type="button"
      onClick={handleSuggestLands}
      disabled={interactionLocked}
      className={menuButtonClass({
        tone: "neutral",
        size: "xs",
        className: (phoneLayout || tabletLayout) ? "min-h-11" : undefined,
      })}
    >
      {t("limitedDeck.autoLands")}
    </button>
  ) : null;
  const suggestDeckVisible = editableController?.onAutoSuggestDeck !== undefined;
  const suggestDeckEnabled = suggestDeckVisible && !interactionLocked;
  const suggestDeckControl = suggestDeckVisible ? (
    <button
      type="button"
      onClick={() => void handleSuggestDeck()}
      disabled={!suggestDeckEnabled}
      className={menuButtonClass({
        tone: "emerald",
        // The desktop rail wraps its controls: one height keeps them inside a
        // 720px window, where Submit must stay in view.
        size: responsiveLayout === "desktop" ? "xs" : "sm",
        disabled: !suggestDeckEnabled,
        className: phoneLayout ? "min-h-11" : undefined,
      })}
    >
      {t("limitedDeck.suggestDeck")}
    </button>
  ) : null;
  const deckStatsControl = responsiveLayout === "desktop" ? (
    <PopoverMenu
      ariaLabel={t("limitedDeck.deckStats")}
      variant="dialog"
      menuWidthPx={640}
      renderTrigger={({ ref, open, toggle }) => (
        <button
          ref={ref}
          type="button"
          aria-expanded={open}
          aria-haspopup="dialog"
          onClick={toggle}
          className={menuButtonClass({ tone: "neutral", size: "xs" })}
        >
          {t("limitedDeck.deckStats")}
        </button>
      )}
    >
      {() => (
        <div data-deck-stats-overlay className="grid max-h-[min(76vh,720px)] gap-5 overflow-y-auto p-4">
          <ManaCurve curve={deckStatistics?.curve ?? null} unavailableLabel={statisticsLabel} colorDistribution={colorDistribution} />
          <DeckStatistics analysis={displayedAnalysis} unavailableLabel={statisticsLabel} />
        </div>
      )}
    </PopoverMenu>
  ) : null;
  const hasDraftLog = (view.draft_log?.seats.length ?? 0) > 0;
  const deckToolClass = (disabled = false) => menuButtonClass({
    tone: "neutral",
    size: "xs",
    disabled,
    className: responsiveLayout === "desktop" ? undefined : "min-h-11",
  });
  // The tools that read the Deck without changing it, and the way out of a
  // reopened deck: every layout shows them together.
  const deckTools = (
    <>
      {hasDraftLog && (
        <button
          type="button"
          onClick={(event) => {
            draftLogOpenerRef.current = event.currentTarget;
            setDraftLogOpen(true);
          }}
          className={deckToolClass()}
        >
          {t("draftLog.openButton")}
        </button>
      )}
      <ExportDeckControl deck={exportableDeck} triggerClassName={deckToolClass} />
      <SampleHandControl
        kind={view.kind}
        deck={deckAnalysis?.sample_deck ?? []}
        commanders={designationRequired ? commanders : []}
        triggerClassName={deckToolClass}
      />
      {editableController?.onKeepSubmittedDeck && (
        <button type="button" onClick={editableController.onKeepSubmittedDeck} disabled={isSubmitting}
          className={deckToolClass(isSubmitting)}
        >{t("limitedDeck.keepSubmittedDeck")}</button>
      )}
    </>
  );
  const desktopDeckControls = responsiveLayout === "desktop" ? (
    <div data-desktop-deck-controls className="flex flex-wrap items-center gap-1">
      {landControls}
      {autoLandsControl}
      {deckStatsControl}
      {deckTools}
      {suggestDeckControl}
      {clearControl}
      {cardDataNotice}
    </div>
  ) : <>{landControls}{autoLandsControl}{deckTools}{clearControl}{cardDataNotice}</>;

  const compactLandControls = landPicker(
    (phoneLayout || tabletLayout) ? pickerLabel : offersNonlands ? t("limitedDeck.cards") : t("limitedDeck.lands"),
    phoneLayout || tabletLayout,
  );
  const submitControl = (size: "sm" | "md", className?: string) => (
    <button
      type="button"
      onClick={() => void handleSubmit()}
      disabled={!deckValid || isSubmitting || interactionLocked}
      className={menuButtonClass({
        tone: "emerald",
        size,
        disabled: !deckValid || isSubmitting || interactionLocked,
        className,
      })}
    >
      {t("limitedDeck.submitDeck")}
    </button>
  );
  const desktopSubmitControl = submitControl("md", "w-full");
  const listRail = editableController && (
    <DeckTextList sections={deckListSections} disabled={interactionLocked} onCardHover={handleHover} />
  );
  // Desktop shows the Clear feedback with the Deck's controls; tablet keeps its
  // curve and Submit in its dock.
  const listRailFooter = editableController && (
    <div data-list-rail-summary className="flex flex-col gap-2">
      {tabletLandscapeLayout && undoFeedback}
      {!tabletLayout && (
        <ManaCurve curve={deckStatistics?.curve ?? null} unavailableLabel={statisticsLabel} colorDistribution={colorDistribution} presentation="compact" />
      )}
      <span className="text-sm">
        <DeckStatus total={deckNames.length} breakdown={deckBreakdown} min={minDeckSize} readiness={readiness} compact />
      </span>
      {!tabletLayout && desktopSubmitControl}
    </div>
  );
  const inspectorTabs = [
    { key: "deck", label: t("workspace.count.deck", { count: deckNames.length }) },
    { key: "stats", label: t("workspace.inspector.stats") },
  ] as const;
  const inspectorRail = editableController && (
    <>
      <CardInspector card={inspectedCard} emptyLabel={t("workspace.inspector.empty")} />
      <div role="tablist" aria-label={t("workspace.inspector.rail")} className="grid shrink-0 grid-cols-2 overflow-hidden rounded-[8px] border border-hairline">
        {inspectorTabs.map(({ key, label }, index) => (
          <button
            key={key}
            id={`${inspectorTabsId}-tab-${key}`}
            type="button"
            role="tab"
            aria-selected={inspectorTab === key}
            aria-controls={`${inspectorTabsId}-panel`}
            tabIndex={inspectorTab === key ? 0 : -1}
            onClick={() => setInspectorTab(key)}
            onKeyDown={(event) => {
              if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
              event.preventDefault();
              const next = inspectorTabs[(index + 1) % inspectorTabs.length];
              setInspectorTab(next.key);
              document.getElementById(`${inspectorTabsId}-tab-${next.key}`)?.focus();
            }}
            className={`min-h-8 px-2 text-xs font-medium ${inspectorTab === key ? "bg-jade/15 text-jade-text" : "text-fg-muted hover:bg-white/[0.06] hover:text-fg"}`}
          >
            {label}
          </button>
        ))}
      </div>
      <div
        id={`${inspectorTabsId}-panel`}
        role="tabpanel"
        aria-labelledby={`${inspectorTabsId}-tab-${inspectorTab}`}
        className="flex flex-col gap-3"
      >
        {inspectorTab === "deck" ? (
          <DeckTextList sections={deckListSections} columns={2} disabled={interactionLocked} onCardHover={handleHover} />
        ) : (
          <>
            <ManaCurve curve={deckStatistics?.curve ?? null} unavailableLabel={statisticsLabel} colorDistribution={colorDistribution} presentation="compact" />
            <DeckStatistics analysis={displayedAnalysis} unavailableLabel={statisticsLabel} />
          </>
        )}
      </div>
    </>
  );
  // Tablet keeps its curve and Submit in its dock.
  const inspectorRailFooter = editableController && (
    <div data-inspector-rail-summary className="flex flex-col gap-2">
      {tabletLandscapeLayout && undoFeedback}
      <span className="text-sm">
        <DeckStatus total={deckNames.length} breakdown={deckBreakdown} min={minDeckSize} readiness={readiness} compact />
      </span>
      {!tabletLayout && desktopSubmitControl}
    </div>
  );
  const stacksRail = editableController && (
    <>
      <DeckStatus total={deckNames.length} breakdown={deckBreakdown} min={minDeckSize} readiness={readiness} />
      {/* The curve before the lands, so it shows without scrolling. Tablet
          keeps its curve and Submit in its dock. */}
      {!tabletLayout && (
        <ManaCurve curve={deckStatistics?.curve ?? null} unavailableLabel={statisticsLabel} colorDistribution={colorDistribution} presentation="compact" />
      )}
      <section data-stacks-lands className="space-y-2">
        <h3 className="text-xs font-semibold text-fg">{t("limitedDeck.basicLandsCount", { count: basicLandCount })}</h3>
        {stepperBasicNames.map((name) => basicLandRow(name, editableController))}
      </section>
      {otherLandRows.length > 0 && (
        <div data-stacks-other-lands>
          <DeckTextList sections={[otherLandsSection]} disabled={interactionLocked} onCardHover={handleHover} />
        </div>
      )}
      {/* Desktop shows Undo feedback with the Deck board's controls; tablet-portrait keeps it in its dock. */}
      {tabletLandscapeLayout && undoFeedback}
    </>
  );
  const submissionAlert = displayedSubmissionError && (
    <p
      role="alert"
      className="rounded-lg border border-red-400/40 bg-red-500/10 px-3 py-2 text-sm text-red-100"
    >
      <span className="font-medium">{t("limitedDeck.validationTitle")}: </span>
      {displayedSubmissionError}
    </p>
  );
  const tabletPortraitDeckBar = poolChangesEnabled && responsiveLayout === "tablet-portrait";
  const desktopDeckRail = poolChangesEnabled && responsiveLayout === "desktop";
  const emptyDeckHint = deckNames.length === 0 && (
    <p className="px-2 text-xs text-fg-muted">{t("limitedDeck.emptyDeckHint")}</p>
  );
  const workspaceBoard = (
    <DraftWorkspace
      pool={pool}
      poolGroups={view.pool_groups}
      distribution={view.distribution}
      workspace={workspace}
      preferences={preferences}
      interactionLocked={interactionLocked}
      dragController={dragController}
      deckControls={desktopDeckRail
        ? <>{desktopDeckControls}{undoFeedback}{emptyDeckHint}</>
        : desktopDeckControls}
      compactDeckControls={<>{compactLandControls}{autoLandsControl}{deckTools}</>}
      responsiveLayout={responsiveLayout}
      responsiveContext="builder"
      fixedPool={!poolChangesEnabled}
      deckOnlyIds={deckOnlyIds}
      phoneActions={<div className="flex flex-wrap gap-1 p-2">{suggestDeckControl}{compactLandControls}{autoLandsControl}{clearControl}{deckTools}{undoFeedback}{cardDataNotice}</div>}
      phoneDeckBasicIds={basicLandIds}
      phoneDeckSection={phoneDeckSection}
      phoneAnalysis={(
        <aside data-mobile-builder-analysis className="shrink-0 px-3 pb-3">
          <ManaCurve curve={deckStatistics?.curve ?? null} unavailableLabel={statisticsLabel} colorDistribution={colorDistribution} presentation="compact" />
        </aside>
      )}
      stacksRail={stacksRail}
      listRail={listRail}
      listRailFooter={listRailFooter}
      inspectorRail={inspectorRail}
      inspectorRailFooter={inspectorRailFooter}
      onOpenLayoutSettings={() => setLayoutSettingsOpen(true)}
      layoutSettingsButtonRef={layoutSettingsButtonRef}
      stacksRailFooter={!tabletLayout && editableController && desktopSubmitControl}
      deckAnalysis={displayedAnalysis ?? undefined}
      deckLandIds={deckLandIds}
      deckLandIdsPending={deckAnalysisState.status === "pending"}
      onDeckFocusFallback={requestDeckFocus}
      deckBoardStatus={<>
        {/* Tablet-landscape keeps Submit in its dock; its Undo feedback has no rail to sit in. */}
        {tabletLandscapeLayout && undoFeedback}
        <span className="text-sm">
          <DeckStatus total={deckNames.length} breakdown={deckBreakdown} min={minDeckSize} readiness={readiness} compact />
        </span>
        {!tabletLayout && submitControl("sm", "shrink-0")}
      </>}
      tabletDeckBarStatus={tabletPortraitDeckBar && (
        <DeckStatus total={deckNames.length} breakdown={deckBreakdown} min={minDeckSize} readiness={readiness} compact />
      )}
      deckSummary={<>
        {!desktopDeckRail && emptyDeckHint}
        {!desktopDeckRail && !tabletPortraitDeckBar && undoFeedback}
        {!tabletLayout && <ManaCurve curve={deckStatistics?.curve ?? null} unavailableLabel={statisticsLabel} colorDistribution={colorDistribution} presentation="compact" />}
        {!tabletPortraitDeckBar && <DeckStatus total={deckNames.length} breakdown={deckBreakdown} min={minDeckSize} readiness={readiness} />}
        {!tabletLayout && desktopSubmitControl}
      </>}
      readLatestWorkspace={controller.readLatestWorkspace}
      onWorkspaceChange={handleWorkspaceChange}
      onPreferencesChange={onPreferencesChange}
      onCardHover={handleHover}
    />
  );
  const commanderControls = designationRequired && deckFormatConfig ? (
    <section className="flex flex-col gap-2">
      {eligibilityFailed && (
        <p role="alert" className="text-xs text-amber-300/80">
          {t("limitedDeck.commanderUnavailable")}
        </p>
      )}
      {fillers.map((granted) => (
        <div key={granted.card_name} className="flex flex-col gap-1">
          <p className="text-xs text-white/45">
            {t("limitedDeck.grantedFiller", {
              name: granted.card_name,
              maximum: granted.max_copies,
            })}
          </p>
          {editableController && (
            <LandRow
              name={granted.card_name}
              colorClass="bg-cyan-300"
              count={deckVirtualBasics.filter((card) => card.name === granted.card_name).length}
              locked={interactionLocked}
              incrementDisabled={additionCapacity(granted.card_name) <= 0}
              onDecrement={() => editableController.onRemoveBasicLand(granted.card_name)}
              onIncrement={() => addCard(editableController, granted.card_name)}
            />
          )}
        </div>
      ))}
      <CommanderPanel
        commanders={commanders}
        deck={commanderDeckEntries}
        deckComposition="commanders-inside"
        cardDataCache={cardDataCache}
        deckSizeRule={deckFormatConfig.deck_size}
        commanderCandidates={commanderCandidateNames}
        onSetCommander={handleSetCommander}
        onRemoveCommander={handleRemoveCommander}
        companion={companionDesignationEnabled ? (companion ?? undefined) : undefined}
        companionCandidates={companionDesignationEnabled ? companionCandidates : null}
        onSetCompanion={handleSetCompanion}
        onRemoveCompanion={handleRemoveCompanion}
        onCardHover={handleHover}
        formatValidationReasons={compatibility.reasons}
        commanderColorIdentity={compatibility.commanderColorIdentity}
      />
      {compatibility.unavailable && (
        <p role="alert" className="text-xs text-amber-300/80">
          {t("limitedDeck.compatibilityUnavailable")}
        </p>
      )}
      {!designationSatisfied && (
        <p className="text-xs text-white/55">{t("limitedDeck.commanderRequired")}</p>
      )}
    </section>
  ) : null;
  const companionControls = (companionDesignationEnabled && !designationRequired && companionCandidates && companionCandidates.length > 0) ? (
    <LimitedCompanionPanel
      companion={companion}
      companionCandidates={companionCandidates}
      onSetCompanion={handleSetCompanion}
      onRemoveCompanion={handleRemoveCompanion}
      onCardHover={handleHover}
      compatibilityReasons={compatibility.reasons}
      compatibilityPending={compatibility.pending}
      compatibilityUnavailable={compatibility.unavailable}
      isCompatible={compatibility.compatible}
    />
  ) : null;
  const compactCommanderControls = commanderControls ? (
    <PopoverMenu
      ariaLabel={tDeckBuilder("commanderPanel.heading")}
      variant="dialog"
      menuWidthPx={320}
      renderTrigger={({ ref, open, toggle }) => (
        <button
          ref={ref}
          type="button"
          aria-expanded={open}
          aria-haspopup="dialog"
          onClick={toggle}
          className={menuButtonClass({
            tone: "neutral",
            size: "sm",
            className: "min-h-11 shrink-0",
          })}
        >
          {tDeckBuilder("commanderPanel.heading")}
        </button>
      )}
    >
      {() => <div className="overflow-y-auto p-3">{commanderControls}</div>}
    </PopoverMenu>
  ) : null;
  const compactCompanionControls = companionControls ? (
    <PopoverMenu
      ariaLabel={tDeckBuilder("commanderPanel.companion.heading")}
      variant="dialog"
      menuWidthPx={320}
      renderTrigger={({ ref, open, toggle }) => (
        <button
          ref={ref}
          type="button"
          aria-expanded={open}
          aria-haspopup="dialog"
          onClick={toggle}
          className={menuButtonClass({
            tone: companion ? "blue" : "neutral",
            size: "sm",
            className: "min-h-11 shrink-0",
          })}
        >
          {companion ?? tDeckBuilder("commanderPanel.companion.heading")}
        </button>
      )}
    >
      {() => <div className="overflow-y-auto p-3">{companionControls}</div>}
    </PopoverMenu>
  ) : null;

  return (
    <div
      ref={builderRootRef}
      data-responsive-builder-layout={responsiveLayout}
      style={{
        "--collapsed-sideboard-card-width": `${DRAFT_WORKSPACE_COLLAPSED_SIDEBOARD_CARD_WIDTH_PX}px`,
      } as CSSProperties}
      className={phoneLayout
        ? `flex h-[calc(100dvh_-_4rem)] min-h-0 flex-col gap-4 overflow-hidden ${phoneDrawer ? "pb-[112px]" : "pb-[67px]"}`
        : tabletLayout
          ? responsiveHeightMode === "container"
            ? "flex h-full min-h-0 flex-col gap-1 overflow-hidden"
            : "flex h-[calc(100dvh_-_4rem)] min-h-0 flex-col gap-1 overflow-hidden"
          : desktopDeckRail
            ? `flex min-h-min flex-col gap-4 overflow-hidden ${responsiveHeightMode === "container" ? "flex-1" : "h-[calc(100dvh_-_12rem)]"}`
            : "flex h-full flex-col gap-4"}
    >
      {layoutSettingsOpen && (
        <PreferencesModal
          initialTab="visual"
          highlight="deck-builder"
          onClose={() => setLayoutSettingsOpen(false)}
          returnFocusRef={layoutSettingsButtonRef}
        />
      )}
      {draftLogOpen && hasDraftLog && (
        <DraftLogModal
          view={view}
          onClose={() => setDraftLogOpen(false)}
          returnFocusRef={draftLogOpenerRef}
        />
      )}
      <HoverCardPreview
        // The Inspector shows the card in its panel instead of a floating preview.
        card={inspectorLayout ? null : hoveredCard}
        mode={draftCardPreviewMode}
        hoverDelayMs={0}
        mobileLayout="compact"
        onDismiss={() => handleHover(null)}
      />
      {!phoneLayout && (!poolChangesEnabled || tabletLayout) && (
        <>
        <div
          data-desktop-deck-status-actions={responsiveLayout === "desktop" ? "" : undefined}
          className={responsiveLayout === "desktop"
            ? "grid grid-cols-[minmax(0,1fr)_minmax(0,calc(var(--collapsed-sideboard-card-width)_+_2px))] gap-[clamp(4px,1vw,16px)]"
            : "flex items-center gap-2"}
        >
          {!poolChangesEnabled && <DeckStatus
            total={deckNames.length}
            breakdown={deckBreakdown}
            min={minDeckSize}
            readiness={readiness}
            className={responsiveLayout === "desktop" || tabletLayout ? "w-full flex-1" : undefined}
          />}
          {!poolChangesEnabled && responsiveLayout === "desktop" && desktopSubmitControl}
          {tabletLayout && (
            <div className="ml-auto flex items-center gap-2">
              {compactCommanderControls}
              {compactCompanionControls}
            </div>
          )}
        </div>
        </>
      )}
      {responsiveLayout === "desktop" && !designationRequired && !companionControls && submissionAlert}

      {tabletLayout ? (
        <>
          {/* The board gets every remaining pixel; the dock never scrolls away. */}
          <div
            data-tablet-builder-board
            data-tablet-landscape-builder-board={tabletLandscapeLayout ? "" : undefined}
            className="flex min-h-0 w-full min-w-0 flex-1 flex-col overflow-hidden"
          >
            {workspaceBoard}
          </div>
          <aside
            data-tablet-builder-dock
            data-tablet-landscape-builder-dock={tabletLandscapeLayout ? "" : undefined}
            className="shrink-0 border-t border-white/10 bg-slate-950/92 px-3 py-2 shadow-[0_-12px_30px_rgba(0,0,0,0.32)]"
          >
            {tabletLandscapeLayout ? (
              <>
                <div
                  data-tablet-landscape-builder-row
                  className={`grid ${suggestDeckVisible
                    ? "grid-cols-[minmax(0,45fr)_minmax(0,15fr)_minmax(0,20fr)_minmax(0,20fr)]"
                    : "grid-cols-[minmax(0,55fr)_minmax(0,20fr)_minmax(0,25fr)]"} gap-2`}
                >
                  <div data-tablet-landscape-builder-slot="curve" className="min-w-0">
                    <ManaCurve
                      curve={deckStatistics?.curve ?? null}
                      unavailableLabel={statisticsLabel}
                      colorDistribution={colorDistribution}
                      presentation="compact"
                    />
                  </div>
                  <div
                    data-tablet-landscape-builder-slot="average"
                    className="flex min-w-0 items-center justify-center"
                  >
                    <AverageManaCost mean={deckStatistics?.mean_mana_value ?? null} />
                  </div>
                  {suggestDeckVisible && (
                    <div data-tablet-landscape-builder-slot="suggest" className="min-w-0">
                      <button
                        type="button"
                        onClick={() => void handleSuggestDeck()}
                        disabled={!suggestDeckEnabled}
                        className={menuButtonClass({
                          tone: "emerald",
                          size: "sm",
                          disabled: !suggestDeckEnabled,
                          className: "w-full",
                        })}
                      >
                        {t("limitedDeck.suggestDeck")}
                      </button>
                    </div>
                  )}
                  <div data-tablet-landscape-builder-slot="submit" className="min-w-0">
                    <button
                      type="button"
                      onClick={() => void handleSubmit()}
                      disabled={!deckValid || isSubmitting || interactionLocked}
                      className={menuButtonClass({
                        tone: "emerald",
                        size: "sm",
                        disabled: !deckValid || isSubmitting || interactionLocked,
                        className: "w-full",
                      })}
                    >
                      {t("limitedDeck.submitDeck")}
                    </button>
                  </div>
                </div>
                {submissionAlert && <div className="mt-2">{submissionAlert}</div>}
              </>
            ) : (
              <>
                <div data-tablet-builder-summary className="grid grid-cols-4 gap-3 overflow-hidden">
                  <section className="col-span-3 min-w-0">
                    <ManaCurve curve={deckStatistics?.curve ?? null} unavailableLabel={statisticsLabel} colorDistribution={colorDistribution} />
                  </section>
                  <section className="col-span-1 flex min-w-0 items-center justify-center">
                    <AverageManaCost mean={deckStatistics?.mean_mana_value ?? null} />
                  </section>
                </div>
                {undoFeedback && <div className="mt-2">{undoFeedback}</div>}
                {submissionAlert && <div className="mt-2">{submissionAlert}</div>}
                <div data-tablet-builder-actions className={`mt-2 grid ${suggestDeckVisible ? "grid-cols-2" : "grid-cols-1"} gap-2`}>
                  {suggestDeckVisible && (
                    <button
                      type="button"
                      onClick={() => void handleSuggestDeck()}
                      disabled={!suggestDeckEnabled}
                      className={menuButtonClass({
                        tone: "emerald",
                        size: "sm",
                        disabled: !suggestDeckEnabled,
                        className: "w-full",
                      })}
                    >
                      {t("limitedDeck.suggestDeck")}
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={() => void handleSubmit()}
                    disabled={!deckValid || isSubmitting || interactionLocked}
                    className={menuButtonClass({
                      tone: "emerald",
                      size: "md",
                      disabled: !deckValid || isSubmitting || interactionLocked,
                      className: "w-full",
                    })}
                  >
                    {t("limitedDeck.submitDeck")}
                  </button>
                </div>
              </>
            )}
          </aside>
        </>
      ) : (
        <div
          data-responsive-workspace-layout
          className="flex min-h-0 flex-1 flex-col gap-6 xl:flex-row"
        >
          {/* Primary board: exact-instance deck/sideboard placement authority. */}
          <div className="flex min-h-0 w-full min-w-0 flex-[7] flex-col overflow-hidden">
            {workspaceBoard}
          </div>

          {phoneLayout && !poolChangesEnabled && (
            <aside
              data-mobile-builder-analysis
              className="shrink-0 space-y-3 border-t border-white/10 pt-3"
            >
              <ManaCurve
                curve={deckStatistics?.curve ?? null}
                unavailableLabel={statisticsLabel}
                colorDistribution={colorDistribution}
                presentation="compact"
              />
            </aside>
          )}

          {!phoneLayout && (designationRequired || Boolean(companionControls)) && (
          <div
            data-desktop-builder-analysis
            className="flex w-full min-w-[220px] flex-[1.25] flex-col gap-6 overflow-y-auto xl:w-auto"
          >
            {commanderControls}
            {companionControls}
            {submissionAlert}
          </div>
          )}
        </div>
      )}
      {phoneDrawer && (
        // The phone Drawer layout's Deck: a bar along the bottom with the count,
        // type counts, a tiny curve, View deck and Submit, that opens over the
        // Pool to the Deck's rows, its basic-land steppers and its actions.
        <div
          data-phone-deck-drawer={drawerOpen ? "open" : "closed"}
          onKeyDown={(event) => {
            if (event.key !== "Escape" || !drawerOpen) return;
            setDrawerOpen(false);
            drawerToggleRef.current?.focus();
          }}
          className="fixed inset-x-[9px] bottom-0 z-40 flex max-h-[80dvh] flex-col rounded-t-[12px] border-t border-jade/30 bg-slate-950 shadow-[0_-12px_30px_rgba(0,0,0,0.42)]"
        >
          {drawerOpen && (
            <section
              id={drawerId}
              aria-label={t("workspace.drawer.label")}
              className="flex min-h-0 flex-1 flex-col"
            >
              <h2 className="shrink-0 border-b border-hairline px-3 py-2 font-display text-sm font-semibold text-fg">
                {t("workspace.count.deck", { count: deckNames.length })}
              </h2>
              <div data-phone-deck-drawer-scroll className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto overscroll-contain p-3">
                <DeckTextList
                  sections={deckListSections}
                  rowAction="button"
                  emptyLabel={t("limitedDeck.emptyDeckHint")}
                  disabled={interactionLocked}
                  onCardHover={handleHover}
                />
                {editableController && (
                  <section data-phone-deck-drawer-lands className="space-y-2">
                    <h3 className="text-xs font-semibold text-fg">{t("limitedDeck.basicLandsCount", { count: basicLandCount })}</h3>
                    {stepperBasicNames.map((name) => basicLandRow(name, editableController))}
                  </section>
                )}
                <div className="flex flex-wrap gap-1">
                  {suggestDeckControl}{compactLandControls}{autoLandsControl}{clearControl}{deckTools}{undoFeedback}{cardDataNotice}
                </div>
              </div>
            </section>
          )}
          <div
            data-phone-deck-drawer-bar
            className="flex shrink-0 flex-col gap-1.5 border-t border-hairline px-2.5 pb-[calc(7px_+_env(safe-area-inset-bottom))] pt-2"
          >
            <div className="flex items-center gap-2">
              <span className="min-w-0 flex-1 text-xs">
                <DeckStatus total={deckNames.length} breakdown={deckBreakdown} min={minDeckSize} readiness={readiness} compact />
              </span>
              <div className="w-20 shrink-0">
                <ManaCurve curve={deckStatistics?.curve ?? null} unavailableLabel={statisticsLabel} colorDistribution={colorDistribution} presentation="tiny" />
              </div>
            </div>
            <div className="flex items-center gap-2">
              <button
                ref={drawerToggleRef}
                type="button"
                aria-expanded={drawerOpen}
                aria-controls={drawerOpen ? drawerId : undefined}
                onClick={() => setDrawerOpen((open) => !open)}
                className={menuButtonClass({ tone: "neutral", size: "md", className: "min-h-11 flex-1" })}
              >
                {drawerOpen ? t("workspace.drawer.done") : t("workspace.drawer.view")}
              </button>
              {compactCommanderControls}
              {compactCompanionControls}
              {submitControl("md", "min-h-11 flex-1")}
            </div>
          </div>
        </div>
      )}
      {phoneLayout && !phoneDrawer && (
        <div
          data-mobile-builder-submit-dock
          className="fixed inset-x-[9px] bottom-0 z-40 flex min-h-[calc(59px_+_env(safe-area-inset-bottom))] items-center gap-2.5 border-t border-jade/30 bg-slate-950 px-2.5 py-[7px] shadow-[0_-12px_30px_rgba(0,0,0,0.42)]"
        >
          <div className="flex min-w-0 flex-1 flex-col gap-0.5">
            <strong className="shrink-0 text-xs text-fg">
              {t("workspace.zone.deck")} {deckNames.length} {t("limitedDeck.cardCount", { min: minDeckSize })}
            </strong>
            <div className="flex flex-wrap items-baseline gap-x-1 text-[10px] text-fg-muted">
              {deckBreakdown !== undefined && <span data-mobile-deck-breakdown>
                {t("limitedDeck.spellCount", { count: deckBreakdown.spells })} + {t("limitedDeck.landCount", { count: deckBreakdown.lands })} ·
              </span>}
              <span data-mobile-deck-remaining>{readiness.label}</span>
            </div>
          </div>
          {compactCommanderControls}
          {compactCompanionControls}
          <button
            type="button"
            onClick={() => void handleSubmit()}
            disabled={!deckValid || isSubmitting || interactionLocked}
            className={menuButtonClass({
              tone: "emerald",
              size: "md",
              disabled: !deckValid || isSubmitting || interactionLocked,
            })}
          >
            {t("limitedDeck.submitDeck")}
          </button>
        </div>
      )}
    </div>
  );
}

// ── Deck status bar ─────────────────────────────────────────────────────

function DeckStatus({ total, breakdown: counts, min, readiness, className, compact = false }: {
  total: number;
  /** The engine's spell and land counts for this exact Deck, when known. */
  breakdown?: { spells: number; lands: number };
  min: number;
  /** The builder's one readiness verdict; the same one Submit is gated by. */
  readiness: DeckReadiness;
  className?: string;
  compact?: boolean;
}) {
  const { t } = useTranslation("draft");
  const valid = readiness.ready;
  const pct = Math.min(100, (total / min) * 100);

  const count = <>{total} <span className="text-white/40">{t("limitedDeck.cardCount", { min })}</span></>;
  const breakdown = counts === undefined ? null : (
    <span>{t("limitedDeck.spellCount", { count: counts.spells })} + {t("limitedDeck.landCount", { count: counts.lands })}</span>
  );
  const status = valid
    ? <span className="font-medium text-emerald-300">{readiness.label}</span>
    : <span className="text-white/55">{readiness.label}</span>;

  if (compact) {
    return <span data-deck-status className="flex flex-wrap items-baseline gap-x-3">
      <span className="text-fg">{count}</span>
      {breakdown}
      {status}
    </span>;
  }

  return (
    <div data-deck-status className={`rounded-[16px] border border-white/10 bg-black/18 px-4 py-3 backdrop-blur-md ${className ?? ""}`}>
      <div className="flex items-baseline justify-between">
        <span className="text-sm font-medium text-white">{count}</span>
        <span className="text-xs text-white/45">{breakdown}<span className="ml-2">{status}</span></span>
      </div>
      <div className="mt-2 h-1.5 overflow-hidden rounded-full bg-white/8">
        <div
          className={`h-full rounded-full transition-all duration-300 ${valid ? "bg-emerald-400/80" : "bg-white/30"}`}
          style={{ width: `${pct}%` }}
        />
      </div>
    </div>
  );
}
