import { type DeckSleeveRecord, type ProfileSleeve } from "../../services/sleeves.ts";
import { useState, useCallback, useEffect, useMemo, useRef } from "react";
import { useTranslation } from "react-i18next";
import type { ScryfallCard } from "../../services/scryfall";
import { resolveOracleIdSync } from "../../services/scryfall";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useAppNotificationStore } from "../../stores/appToastStore";
import type { ParsedDeck, DeckEntry, FinishIntent } from "../../services/deckParser";
import { isCurrentDeckCardTarget, type CommanderTarget, type DeckCardTarget } from "./deckGrouping";
import { resolveCommander } from "../../services/commanderResolution";
import { addOneCopy, commanderDeckEntry, commanderNames, countDeckEntriesByName, deckEntryKey, deckEntryPrintingKey, deduplicateEntries, expandParsedDeck, parsedDeckHasCards, removeOneCopy, repairParsedDeck, takeOneCopy, toCommanderEntry } from "../../services/deckParser";
import { evaluateDeckCompatibility, evaluateDeckFormatGate, type DeckCompatibilityResult } from "../../services/deckCompatibility";
import {
  STORAGE_KEY_PREFIX,
  adoptSavedDeckRewrite,
  captureSavedDeck,
  freeDeckName,
  getDeckMeta,
  listFolders,
  loadSavedDeck,
  loadSavedDeckBracket,
  loadSavedDeckComboDeclaration,
  onSavedDeckRewritten,
  saveBuilderDeck,
  requireSavedDeckUnchanged,
  setDeckFolder,
  stampDeckMeta,
  setDeckSleeve,
  writeSavedDeckData,
  type SavedDeckSnapshot,
} from "../../constants/storage";
import { SavedDeckChangedError, withSavedDeckLibrary } from "../../services/savedDeckTransaction";
import { canonicalizeDeckNames } from "../../services/canonicalCardNames";
import { attemptSavedDeckWrite } from "../../services/savedDeckWriteFailure";
import { loadPreconDeckMap } from "../../hooks/useDecks";
import { preconDeckEntryToParsedDeck } from "../../services/preconDecks";
import { useDeckCardData } from "../../hooks/useDeckCardData";
import type { CardSearchFilters } from "./CardSearch";
import { hasSearchCriteria } from "./searchFilters";
import type { GroupMode } from "./deckGrouping";
import type { DeckSizeRule, GameFormat } from "../../adapter/types";
import { DECK_CONSTRUCTION_FORMATS, formatMetadata } from "../../data/formatRegistry";
import {
  BRACKET_TIER_BY_NUMERIC,
  UNDECLARED_COMBO,
  sameComboDeclaration,
  type ComboDeclaration,
  type CommanderBracket,
} from "../../types/bracket";
import { getPreconBracket } from "../../data/preconBrackets";
import { useBracketEstimate } from "../../hooks/useBracketEstimate";
import { useDeckSignals } from "../../hooks/useDeckSignals";
import { projectSignatureSpellForFormat, serializeSavedDeck } from "../../services/savedDeckProjection";
import {
  commanderCandidates,
  commanderPartnerCandidates,
  companionCandidates,
  isCardCommanderEligibleForFormat,
  maxDeckCopies,
  signatureSpellSelectionPolicy,
  type DeckCopyLimit,
} from "../../services/engineRuntime";

export type SupplementarySection = keyof Pick<ParsedDeck, "attraction_deck" | "contraption_deck" | "sticker_sheets">;

const PRECON_PREFIX = "[Pre-built] ";

/** "saved-then-changed": the write committed, but the editor changed while it was pending, so it no longer holds what was written. */
export type SaveOutcome = "refused" | "saved" | "saved-then-changed";

/** Outcome of resolving a save conflict: a `SaveOutcome` for "keepMine", `"loaded"` once a
 *  "load" choice actually replaced the editor with the saved deck, or `undefined` for "dismiss"
 *  or a "load" that bailed (a newer Load/edit won the race). */
export type SaveConflictResolution = SaveOutcome | "loaded";

/** A same-name Save refused because `snapshot.name` no longer held what this editor last loaded
 *  or saved. `snapshot` is the bytes the refusal itself saw (`SavedDeckChangedError.stored`), not
 *  a value re-read afterward — re-basing "Save my version" onto it is what refuses that save again
 *  if a further write lands while this conflict is still being shown. */
export interface SaveConflict {
  snapshot: SavedDeckSnapshot;
}

export type SaveConflictChoice = "load" | "keepMine" | "dismiss";

function listSavedDecks(): string[] {
  const keys: string[] = [];
  for (let i = 0; i < localStorage.length; i++) {
    const key = localStorage.key(i);
    if (key?.startsWith(STORAGE_KEY_PREFIX)) {
      keys.push(key.slice(STORAGE_KEY_PREFIX.length));
    }
  }
  return keys.sort();
}

interface EditorDeck {
  deck: ParsedDeck;
  commanderTargets: CommanderTarget[];
  identity: number;
  revision: number;
}

function retargetCommanders(
  slots: readonly Pick<CommanderTarget, "id" | "entry">[],
  editor: number,
  revision: number,
): CommanderTarget[] {
  return slots.map(({ id, entry }, index) => ({
    id, entry, editor, revision, index, section: "commander", expectedKey: deckEntryKey(entry),
  }));
}

interface UseDeckBuilderParams {
  format: GameFormat;
  onFormatChange: (format: GameFormat) => void;
  initialDeckName?: string | null;
  searchFilters: CardSearchFilters;
}

export function useDeckBuilder({
  format,
  onFormatChange,
  initialDeckName = null,
  searchFilters,
}: UseDeckBuilderParams) {
  const { t } = useTranslation("deck-builder");
  const showNotification = useAppNotificationStore((s) => s.showNotification);
  const [editor, setEditor] = useState<EditorDeck>({
    deck: { main: [], sideboard: [] }, commanderTargets: [], identity: 0, revision: 0,
  });
  const { deck, commanderTargets } = editor;
  // Event handlers and asynchronous continuations share the latest committed editor
  // transition, including writes React has batched but has yet to render.
  const liveEditor = useRef(editor);
  const nextCommanderId = useRef(0);
  const publishEditor = useCallback((next: EditorDeck) => {
    liveEditor.current = next;
    setEditor(next);
  }, []);
  const setDeck = useCallback((update: (prev: ParsedDeck) => ParsedDeck) => {
    const current = liveEditor.current;
    const deck = update(current.deck);
    if (deck !== current.deck) publishEditor({ ...current, deck });
  }, [publishEditor]);
  const invalidateCommanderEditor = useCallback(() => {
    const current = liveEditor.current;
    const identity = current.identity + 1;
    publishEditor({
      ...current, identity,
      commanderTargets: retargetCommanders(current.commanderTargets, identity, current.revision),
    });
  }, [publishEditor]);
  const [searchResults, setSearchResults] = useState<ScryfallCard[]>([]);
  const [deckName, setDeckName] = useState("");
  const [sleeve, setSleeve] = useState<DeckSleeveRecord>();
  const pendingSleeve = useRef<DeckSleeveRecord | undefined>(undefined);
  const [bracket, setBracket] = useState<CommanderBracket | null>(null);
  const [comboDeclaration, setComboDeclaration] =
    useState<ComboDeclaration>(UNDECLARED_COMBO);
  const [savedDecks, setSavedDecks] = useState(listSavedDecks);
  // The deck currently loaded/saved in the editor, by name and stored bytes — not React state:
  // `saveBuilderDeck` and Clone update it inside their own transaction body, with the bytes they
  // just wrote, so a save queued behind an earlier one to the same name sees that write and not
  // a value captured before it (see saveBuilderDeck's doc).
  const savedDeckRef = useRef<SavedDeckSnapshot | null>(null);
  // A SAVED_DECK_REWRITTEN_EVENT that replaced the open deck's stored bytes moves the Save
  // baseline with it, so a later same-name Save is not refused and a rename still moves that deck.
  useEffect(
    () =>
      onSavedDeckRewritten((rewrite) => {
        const baseline = savedDeckRef.current;
        if (baseline) savedDeckRef.current = adoptSavedDeckRewrite(baseline, rewrite);
      }),
    [],
  );
  const [justSaved, setJustSaved] = useState(false);
  const [saveConflict, setSaveConflict] = useState<SaveConflict | null>(null);
  const commanderEntries = useMemo(
    () => commanderTargets.map(({ entry }) => toCommanderEntry(entry)),
    [commanderTargets],
  );
  const commanders = useMemo(() => commanderNames(commanderEntries), [commanderEntries]);
  // Which surface is foregrounded on phone (tablet/desktop show columns and
  // ignore this). Deck-first: the main canvas (deck or, while searching, the
  // results grid) is the default; "info" is the commander + stats rail.
  const [activeSurface, setActiveSurface] = useState<"deck" | "info">("deck");
  // Visual representation of the deck within the main canvas.
  const [deckView, setDeckView] = useState<"list" | "stack">("list");
  // How the main deck is sub-grouped within the canvas (by card type or color).
  const [groupMode, setGroupMode] = useState<GroupMode>("type");
  // Unsaved-changes flag: set on any deck mutation.
  // Drives the leave/load confirmation and the beforeunload guard.
  const [dirty, setDirty] = useState(false);
  // Bumped by every edit (markDirty).
  const editRevision = useRef(0);
  const markDirty = useCallback(() => {
    editRevision.current += 1;
    setDirty(true);
  }, []);
  // Bumped whenever the editor switches to another deck: a Load, or a Clone that opens its copy.
  const deckIdentityRevision = useRef(0);
  interface EditorCapture {
    identity: number;
    edit: number;
  }
  // Captured before an await, so the work after it can tell whether a Load, Clone or edit happened meanwhile.
  const captureEditor = useCallback(
    (): EditorCapture => ({ identity: deckIdentityRevision.current, edit: editRevision.current }),
    [],
  );
  const editorChangedSince = useCallback(
    (captured: EditorCapture) => ({
      reloaded: captured.identity !== deckIdentityRevision.current,
      edited: captured.edit !== editRevision.current,
    }),
    [],
  );
  const { cardDataCache, cacheCards } = useDeckCardData([
    ...deck.main.map((entry) => entry.name),
    ...deck.sideboard.map((entry) => entry.name),
    ...(deck.planar_deck ?? []),
    ...(deck.scheme_deck ?? []),
    ...(deck.attraction_deck ?? []),
    ...(deck.contraption_deck ?? []),
    ...(deck.signature_spell ?? []),
    ...(deck.companion ? [deck.companion] : []),
    ...commanders,
  ]);

  // The latest compatibility result and the request it answers.
  const [compatibilityAnswer, setCompatibilityAnswer] = useState<{
    request: ParsedDeck;
    format: GameFormat;
    result: DeckCompatibilityResult;
  } | null>(null);
  const compatibility = compatibilityAnswer?.result ?? null;
  const [commanderEligibleNames, setCommanderEligibleNames] = useState<Set<string>>(new Set());
  const [signatureSpellCandidates, setSignatureSpellCandidates] = useState<string[] | null>(null);
  const [companionCandidateNames, setCompanionCandidateNames] = useState<string[] | null>(null);
  const [companionEligibilityAnswer, setCompanionEligibilityAnswer] = useState<{
    request: unknown;
    main: Set<string>;
    sideboard: Set<string>;
  } | null>(null);

  const artOverrides = usePreferencesStore((s) => s.artOverrides);
  const clearArtOverride = usePreferencesStore((s) => s.clearArtOverride);
  const [listContextMenu, setListContextMenu] = useState<{ cardName: string; x: number; y: number; target?: DeckCardTarget } | null>(null);
  const [listPickerCard, setListPickerCard] = useState<{ cardName: string; oracleId: string; target?: DeckCardTarget } | null>(null);

  useEffect(() => {
    if (!isCurrentDeckCardTarget(listContextMenu?.target, commanderTargets)) setListContextMenu(null);
    if (!isCurrentDeckCardTarget(listPickerCard?.target, commanderTargets)) setListPickerCard(null);
  }, [commanderTargets, listContextMenu, listPickerCard]);

  const handleListContextMenu = useCallback((cardName: string, x: number, y: number, target: DeckCardTarget) => {
    setListContextMenu({ cardName, x, y, target });
  }, []);

  const handleListChooseArt = useCallback(() => {
    if (!listContextMenu) return;
    const oracleId = resolveOracleIdSync(listContextMenu.cardName);
    if (oracleId) {
      setListPickerCard({ cardName: listContextMenu.cardName, oracleId, target: listContextMenu.target });
    }
  }, [listContextMenu]);

  const handleListClearOverride = useCallback(() => {
    if (!listContextMenu) return;
    const oracleId = resolveOracleIdSync(listContextMenu.cardName);
    if (oracleId) clearArtOverride(oracleId);
  }, [listContextMenu, clearArtOverride]);

  // Touch-friendly art selection: opens the printing picker directly (the picker
  // has both choose-art and use-default), so the alternate-art badge can be a
  // tap target on mobile where right-click context menus don't exist.
  const handleOpenArtPicker = useCallback((cardName: string, target: DeckCardTarget) => {
    const oracleId = resolveOracleIdSync(cardName);
    if (oracleId) setListPickerCard({ cardName, oracleId, target });
  }, []);
  const currentDeck = useMemo<ParsedDeck>(() => ({
    ...deck,
    commander: commanderEntries.length > 0 ? commanderEntries : undefined,
  }), [deck, commanderEntries]);
  const candidateRequest = useMemo(
    () => ({ ...expandParsedDeck(currentDeck), selected_format: format }),
    [currentDeck, format],
  );
  const [candidateAnswer, setCandidateAnswer] = useState<{
    request: typeof candidateRequest;
    names: string[] | null;
  } | null>(null);
  const formatConfig = formatMetadata(format)?.default_config;
  // This editor offers only the commander family's dedicated companion slot.
  const offersDedicatedCompanion = formatMetadata(format)?.companion_slot.type === "CommanderFamily";

  useEffect(() => {
    if (!parsedDeckHasCards(currentDeck)) {
      setCompatibilityAnswer(null);
      return;
    }
    let cancelled = false;
    const timer = setTimeout(() => {
      evaluateDeckCompatibility(currentDeck, { selectedFormat: format }).then((result) => {
        if (!cancelled) setCompatibilityAnswer({ request: currentDeck, format, result });
      }).catch(() => {
        // WASM may not be loaded yet; silently ignore
      });
    }, 300);
    return () => { cancelled = true; clearTimeout(timer); };
  }, [currentDeck, format]);

  const buildCompanionSwapDeck = useCallback(
    (sourceDeck: ParsedDeck, card: string | DeckEntry, fromSection: "main" | "sideboard"): ParsedDeck | null => {
      const cardName = typeof card === "string" ? card : card.name;
      if (sourceDeck.companion === cardName) return null;
      const sectionWithoutSelected = removeOneCopy(sourceDeck[fromSection], card);
      if (sectionWithoutSelected === sourceDeck[fromSection]) return null;
      const prior = sourceDeck.companion;
      const mainBase = fromSection === "main" ? sectionWithoutSelected : sourceDeck.main;
      const sideboard = fromSection === "sideboard" ? sectionWithoutSelected : sourceDeck.sideboard;
      const main = prior && prior !== cardName
        ? addOneCopy(mainBase, prior)
        : mainBase;
      return { ...sourceDeck, main, sideboard, companion: cardName };
    },
    [],
  );

  useEffect(() => {
    let cancelled = false;
    Promise.all([
      signatureSpellSelectionPolicy(candidateRequest),
      offersDedicatedCompanion ? companionCandidates(candidateRequest) : Promise.resolve(null),
    ])
      .then(async ([signaturePolicy, companionNames]) => {
        if (cancelled) return;
        setSignatureSpellCandidates(
          signaturePolicy.type === "Required" ? signaturePolicy.data.candidates : null,
        );
        setCompanionCandidateNames(companionNames);
        if (!offersDedicatedCompanion || !companionNames || companionNames.length === 0) {
          setCompanionEligibilityAnswer({
            request: candidateRequest,
            main: new Set(),
            sideboard: new Set(),
          });
          return;
        }
        const checkSection = async (section: "main" | "sideboard"): Promise<Set<string>> => {
          const names = [
            ...new Set(
              currentDeck[section]
                .map((entry) => entry.name)
                .filter((name) => companionNames.includes(name) && currentDeck.companion !== name),
            ),
          ];
          if (names.length === 0) return new Set();
          // CR 903.5a: the engine's selected-format gate also enforces
          // starting-deck size, which `companionCandidates` never checks. A
          // swap that turns a legal deck illegal (a sideboard promotion
          // returning the prior companion to main grows to 101) must not be
          // offered. Decks already illegal (mid-build, Custom) keep the
          // condition-only check so offers still appear while building.
          let currentLegal = false;
          try {
            currentLegal = (await evaluateDeckFormatGate(currentDeck, { selectedFormat: format })).compatible;
          } catch {
            currentLegal = false;
          }
          const checks = await Promise.all(
            names.map(async (name) => {
              const swapped = buildCompanionSwapDeck(currentDeck, name, section);
              if (!swapped) return null;
              try {
                const res = await companionCandidates({
                  ...expandParsedDeck(swapped),
                  selected_format: format,
                });
                if (!res.includes(name)) return null;
                if (currentLegal && !(await evaluateDeckFormatGate(swapped, { selectedFormat: format })).compatible) {
                  return null;
                }
                return name;
              } catch {
                return null;
              }
            }),
          );
          return new Set(checks.filter((name): name is string => name !== null));
        };
        const [mainEligible, sideboardEligible] = await Promise.all([
          checkSection("main"),
          checkSection("sideboard"),
        ]);
        if (cancelled) return;
        setCompanionEligibilityAnswer({
          request: candidateRequest,
          main: mainEligible,
          sideboard: sideboardEligible,
        });
      })
      .catch(() => {
        if (!cancelled) {
          setSignatureSpellCandidates(null);
          setCompanionCandidateNames(null);
          setCompanionEligibilityAnswer(null);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [buildCompanionSwapDeck, candidateRequest, currentDeck, format, offersDedicatedCompanion]);

  const isCommander = formatConfig?.command_zone ?? false;
  const commanderCandidateNames = isCommander && candidateAnswer?.request === candidateRequest
    ? candidateAnswer.names
    : null;

  useEffect(() => {
    if (!isCommander) return;
    let cancelled = false;
    commanderCandidates(candidateRequest, "commanders-outside")
      .then((names) => {
        if (!cancelled) setCandidateAnswer({ request: candidateRequest, names });
      })
      .catch(() => {
        if (!cancelled) setCandidateAnswer({ request: candidateRequest, names: null });
      });
    return () => { cancelled = true; };
  }, [candidateRequest, isCommander]);

  const deckSizeRule: DeckSizeRule = formatConfig?.deck_size ?? { type: "Minimum", data: 60 };

  useEffect(() => {
    if (!isCommander) {
      setCommanderEligibleNames(new Set());
      return;
    }
    const names = [...new Set(deck.main.map((entry) => entry.name))];
    if (names.length === 0) {
      setCommanderEligibleNames(new Set());
      return;
    }
    let cancelled = false;
    Promise.all(
      names.map(async (name) => [
        name,
        await isCardCommanderEligibleForFormat(name, format),
      ] as const),
    ).then((results) => {
      if (cancelled) return;
      setCommanderEligibleNames(
        new Set(results.filter(([, eligible]) => eligible).map(([name]) => name)),
      );
    }).catch(() => {
      if (!cancelled) setCommanderEligibleNames(new Set());
    });
    return () => {
      cancelled = true;
    };
  }, [deck.main, format, isCommander]);

  const { estimate, outcome: bracketOutcome } = useBracketEstimate({
    deck,
    commanders,
    format,
    declaredTier: bracket === null ? null : BRACKET_TIER_BY_NUMERIC[bracket],
    comboDeclaration,
  });
  const { signals, outcome: signalsOutcome } = useDeckSignals({
    deck,
    commanders,
    format,
  });

  const auditEmptyReason:
    | "not-commander"
    | "no-commander"
    | "card-data-unavailable"
    | undefined =
    !isCommander
      ? "not-commander"
      : commanders.length === 0
        ? "no-commander"
        : bracketOutcome?.kind === "card-data-unavailable"
          ? "card-data-unavailable"
          : undefined;
  const signalsEmptyReason:
    | "not-commander"
    | "no-commander"
    | "card-data-unavailable"
    | undefined =
    !isCommander
      ? "not-commander"
      : commanders.length === 0
        ? "no-commander"
        : signalsOutcome?.kind === "card-data-unavailable"
          ? "card-data-unavailable"
          : undefined;

  const handleScrollToCard = useCallback((cardName: string) => {
    // The target row only exists in the Deck surface's list view (CardEntryRow's
    // [data-card-name] node). The bracket-audit link that calls this lives in the
    // Stats surface, so bring the Deck list forward first; scrollIntoView on a
    // display:none ancestor is a no-op. Defer to the next frame so the surface is
    // laid out before we scroll.
    setActiveSurface("deck");
    setDeckView("list");
    requestAnimationFrame(() => {
      const node = document.querySelector<HTMLElement>(
        `[data-card-name="${cardName.toLowerCase()}"]`,
      );
      node?.scrollIntoView({ behavior: "smooth", block: "center" });
    });
  }, []);

  const handleSearchResults = useCallback(
    (cards: ScryfallCard[], total: number) => {
      // Results render in the main canvas (the "deck" surface). On phone, make
      // sure that surface is foregrounded so a search run from the Info tab or
      // the filter sheet is visible.
      if (!initialDeckName || total > 0 || hasSearchCriteria(searchFilters)) {
        setActiveSurface("deck");
      }
      setSearchResults(cards);
      cacheCards(cards);
    },
    [cacheCards, initialDeckName, searchFilters],
  );

  const handleSearchTrigger = useCallback(() => {
    setActiveSurface("deck");
  }, []);

  const handleAddCard = useCallback((card: ScryfallCard) => {
    cacheCards([card]);
    markDirty();

    setDeck((prev) => ({ ...prev, main: addOneCopy(prev.main, card.name) }));
  }, [cacheCards, markDirty, setDeck]);

  const handleAddSupplementary = useCallback((section: SupplementarySection, name: string) => {
    markDirty();
    setDeck((prev) => ({ ...prev, [section]: [...(prev[section] ?? []), name] }));
  }, [markDirty, setDeck]);

  const handleRemoveSupplementary = useCallback((section: SupplementarySection, index: number) => {
    if (deck[section]?.[index] === undefined) return;
    markDirty();
    setDeck((prev) => ({ ...prev, [section]: prev[section]?.filter((_, i) => i !== index) }));
  }, [deck, markDirty, setDeck]);

  const handleRemoveCard = useCallback(
    (entry: DeckEntry, section: "main" | "sideboard") => {
      if (removeOneCopy(deck[section], entry) === deck[section]) return;
      markDirty();
      setDeck((prev) => {
        const rows = removeOneCopy(prev[section], entry);
        return rows === prev[section] ? prev : { ...prev, [section]: rows };
      });
    },
    [deck, markDirty, setDeck],
  );

  // CR 100.4a: the copy limit applies to the main deck, sideboard, and command
  // zone combined, so the increment gate counts every slot a card can occupy.
  const combinedCopyCounts = useMemo(() => {
    const counts = new Map<string, number>();
    const add = (name: string, n: number) =>
      counts.set(name, (counts.get(name) ?? 0) + n);
    for (const entry of deck.main) add(entry.name, entry.count);
    for (const entry of deck.sideboard) add(entry.name, entry.count);
    for (const name of commanders) add(name, 1);
    for (const name of deck.signature_spell ?? []) add(name, 1);
    if (deck.companion) add(deck.companion, 1);
    return counts;
  }, [deck, commanders]);

  // Distinct names currently in the partition, as a stable key — the ceiling
  // for a (name, format) pair never changes, so this only refetches when the
  // set of names or the format actually changes, not on every count edit.
  const copyLimitKey = useMemo(
    () =>
      [
        ...new Set([...deck.main, ...deck.sideboard].map((entry) => entry.name)),
      ]
        .sort()
        .join("|"),
    [deck.main, deck.sideboard],
  );

  // CR 100.2a / CR 903.5b: the ceiling is engine-resolved per card and format
  // (basic-land exemption, printed overrides like Relentless Rats or Seven
  // Dwarves, four-of vs singleton default). The builder never re-derives it.
  const [copyLimits, setCopyLimits] = useState<Map<string, DeckCopyLimit>>(
    () => new Map(),
  );
  useEffect(() => {
    const names = copyLimitKey ? copyLimitKey.split("|") : [];
    // The engine resolves the ceiling from the whole `FormatConfig`, so an
    // unresolved config (unknown format) leaves the map empty rather than
    // guessing a default client-side.
    if (names.length === 0 || !formatConfig) {
      setCopyLimits(new Map());
      return;
    }
    let cancelled = false;
    Promise.all(
      names.map(
        async (name) => [name, await maxDeckCopies(name, formatConfig)] as const,
      ),
    )
      .then((results) => {
        if (!cancelled) setCopyLimits(new Map(results));
      })
      .catch(() => {
        // WASM may not be loaded yet; an empty map leaves increments open and
        // the engine's compatibility warnings still flag any real violation.
        if (!cancelled) setCopyLimits(new Map());
      });
    return () => {
      cancelled = true;
    };
  }, [copyLimitKey, formatConfig]);

  const canIncrement = useCallback(
    (name: string) => {
      const limit = copyLimits.get(name);
      if (!limit || limit.type === "Unlimited") return true;
      return (combinedCopyCounts.get(name) ?? 0) < limit.data;
    },
    [copyLimits, combinedCopyCounts],
  );

  const handleIncrementCard = useCallback(
    (entry: DeckEntry, section: "main" | "sideboard") => {
      if (!canIncrement(entry.name)) return;
      const key = deckEntryKey(entry);
      if (!deck[section].some((row) => row.count > 0 && deckEntryKey(row) === key)) return;
      markDirty();
      setDeck((prev) => ({
        ...prev,
        [section]: prev[section].map((row) =>
          row.count > 0 && deckEntryKey(row) === key ? { ...row, count: row.count + 1 } : row,
        ),
      }));
    },
    [canIncrement, deck, markDirty, setDeck],
  );

  const replaceOnePrinting = useCallback(
    (target: DeckCardTarget, replacement: DeckEntry) => {
      const { entry, section } = target;
      const key = deckEntryKey(entry);
      const replacementKey = deckEntryKey(replacement);
      if (key === replacementKey) return;
      if (section === "commander") {
        const current = liveEditor.current;
        if (!isCurrentDeckCardTarget(target, current.commanderTargets)) return;
        publishEditor({
          ...current,
          commanderTargets: current.commanderTargets.map((slot, index) =>
            index === target.index ? { ...slot, entry: replacement, expectedKey: replacementKey } : slot,
          ),
        });
        markDirty();
        return;
      }
      if (!deck[section].some((row) => row.count > 0 && deckEntryKey(row) === key)) return;
      const samePrinting = deckEntryPrintingKey(entry) === deckEntryPrintingKey(replacement);

      markDirty();
      setDeck((prev) => {
        const entries = prev[section];
        const index = entries.findIndex((row) => row.count > 0 && deckEntryKey(row) === key);
        if (index === -1) return prev;
        const rows = removeOneCopy(entries, entry);
        // A finish-only edit keeps the printing group's first occurrence in place.
        const insertAt = samePrinting ? index + Number(entries[index].count > 1) : rows.length;
        return { ...prev, [section]: deduplicateEntries([
          ...rows.slice(0, insertAt), replacement, ...rows.slice(insertAt),
        ]) };
      });
    },
    [deck, markDirty, publishEditor, setDeck],
  );

  const handleChangePrinting = useCallback(
    (target: DeckCardTarget, finishIntent: FinishIntent | undefined, chosenSource?: DeckEntry["sourcePrinting"]) => {
      const { entry } = target;
      const sourcePrinting = chosenSource
        ? { ...chosenSource, selection: "explicit" as const }
        : entry.sourcePrinting;
      replaceOnePrinting(target, {
        name: entry.name, count: 1, finishIntent,
        ...(sourcePrinting !== undefined || "sourcePrinting" in entry ? { sourcePrinting } : {}),
      });
    },
    [replaceOnePrinting],
  );

  const handleResetPrinting = useCallback(
    (target: DeckCardTarget) => replaceOnePrinting(target, { name: target.entry.name, count: 1 }),
    [replaceOnePrinting],
  );

  const handleMoveCard = useCallback(
    (entry: DeckEntry, from: "main" | "sideboard") => {
      const to = from === "main" ? "sideboard" : "main";
      const key = deckEntryKey(entry);
      if (!deck[from].some((row) => row.count > 0 && deckEntryKey(row) === key)) return;
      markDirty();
      setDeck((prev) => {
        const current = prev[from].find((row) => row.count > 0 && deckEntryKey(row) === key);
        if (!current) return prev;
        const source = removeOneCopy(prev[from], current);
        return {
          ...prev,
          [from]: source,
          [to]: deduplicateEntries([...prev[to], { ...current, count: 1 }]),
        };
      });
    },
    [deck, markDirty, setDeck],
  );

  // User edits to the name, format and bracket advance editRevision like card edits, so a save that completes
  // after one reports "saved-then-changed". Re-selecting the current format or bracket is not an edit.
  // handleLoad calls the raw setters instead, so loading a deck is not an edit.
  const handleDeckNameChange = useCallback((name: string) => {
    markDirty();
    setDeckName(name);
  }, [markDirty]);

  const handleFormatChange = useCallback((next: GameFormat) => {
    if (next === format) return;
    markDirty();
    onFormatChange(next);
  }, [format, markDirty, onFormatChange]);

  const handleBracketChange = useCallback((next: CommanderBracket | null) => {
    if (next === bracket) return;
    markDirty();
    setBracket(next);
  }, [bracket, markDirty]);

  const handleComboDeclarationChange = useCallback((next: ComboDeclaration) => {
    if (sameComboDeclaration(next, comboDeclaration)) return;
    markDirty();
    setComboDeclaration(next);
  }, [comboDeclaration, markDirty]);

  const applyDeckToEditor = useCallback((next: ParsedDeck, targetFormat: GameFormat = format) => {
    const projected = projectSignatureSpellForFormat(next, targetFormat);
    // This editor's companion slot is the commander family's (CommanderPanel).
    const targetHasDedicatedSlot =
      formatMetadata(targetFormat)?.companion_slot.type === "CommanderFamily";
    const companionInDedicatedSlot = targetHasDedicatedSlot ? projected.companion : undefined;
    const sideboard = !targetHasDedicatedSlot && projected.companion
      && !projected.sideboard.some((entry) => entry.name === projected.companion)
      ? [...projected.sideboard, { count: 1, name: projected.companion }]
      : projected.sideboard;
    const identity = liveEditor.current.identity + 1;
    const revision = 0;
    const slots = (projected.commander ?? []).map((entry) => ({
      entry: commanderDeckEntry(entry), id: nextCommanderId.current++,
    }));
    publishEditor({
      deck: {
        main: deduplicateEntries(projected.main ?? []),
        sideboard: deduplicateEntries(sideboard ?? []),
        planar_deck: projected.planar_deck ? [...projected.planar_deck] : undefined,
        scheme_deck: projected.scheme_deck ? [...projected.scheme_deck] : undefined,
        attraction_deck: projected.attraction_deck ? [...projected.attraction_deck] : undefined,
        contraption_deck: projected.contraption_deck ? [...projected.contraption_deck] : undefined,
        sticker_sheets: projected.sticker_sheets ? [...projected.sticker_sheets] : undefined,
        signature_spell: projected.signature_spell ? [...projected.signature_spell] : undefined,
        companion: companionInDedicatedSlot,
      },
      identity,
      revision,
      commanderTargets: retargetCommanders(slots, identity, revision),
    });
    if (projected.commander?.length && !isCommander) onFormatChange("Commander");
  }, [format, isCommander, onFormatChange, publishEditor]);

  const handleImport = useCallback((imported: ParsedDeck) => {
    applyDeckToEditor(imported);
    markDirty();
  }, [applyDeckToEditor, markDirty]);

  const handleSleeveChange = useCallback(async (choice: ProfileSleeve) => {
    const record: DeckSleeveRecord = {
      choice: choice ?? "profileDefault",
      updatedAt: Date.now(),
    };
    const captured = captureEditor();
    const previous = savedDeckRef.current;
    if (!previous || previous.raw === null) {
      pendingSleeve.current = record;
      setSleeve(record);
      markDirty();
      return;
    }

    const saved = await attemptSavedDeckWrite("save", () => withSavedDeckLibrary((txn) => {
      // Follow a queued save or rename only while the same editor owns the baseline.
      const current = editorChangedSince(captured).reloaded ? previous : savedDeckRef.current ?? previous;
      requireSavedDeckUnchanged(txn, current);
      const previousAt = getDeckMeta(current.name)?.sleeve?.updatedAt ?? 0;
      const next = { ...record, updatedAt: Math.max(record.updatedAt, previousAt + 1) };
      setDeckSleeve(txn, current.name, next);
      return next;
    }));
    if (saved.ok && !editorChangedSince(captured).reloaded) setSleeve(saved.value);
  }, [captureEditor, editorChangedSince, markDirty]);

  const handleSave = useCallback(async (): Promise<SaveOutcome> => {
    if (!deckName.trim()) return "refused";
    const captured = captureEditor();
    // Fixed now, before any await: the name this save should vacate if renamed, and the bytes
    // it should still hold, so a Load of a different deck queued behind this save cannot retarget it.
    const previous = savedDeckRef.current;
    const initialSleeve = pendingSleeve.current;
    // Ask the engine to infer an unmarked commander at save time, outside the edit flow.
    const resolved = isCommander ? await resolveCommander(currentDeck, format) : currentDeck;
    const inferred =
      (resolved.commander?.length ?? 0) > (currentDeck.commander?.length ?? 0);
    const changed = editorChangedSince(captured);
    if (inferred && !changed.reloaded && !changed.edited) {
      // Reflect the engine's choice in the editor so the displayed state
      // matches what we're about to persist.
      applyDeckToEditor(resolved);
    }
    // The editor can still hold spellings the saved-deck name repair already replaced.
    const data = serializeSavedDeck(await canonicalizeDeckNames(resolved), format, bracket, comboDeclaration);
    const nextName = deckName.trim();
    const claimsEditor = () => !editorChangedSince(captured).reloaded;
    let writtenSleeve: DeckSleeveRecord | undefined;
    const readSleeve = () => {
      writtenSleeve = claimsEditor() ? pendingSleeve.current : initialSleeve;
      return writtenSleeve;
    };
    const saved = await attemptSavedDeckWrite("save", async () => {
      try {
        // Observe the actual claim under the library lock. A queued save can
        // encounter a different current key than the one captured at click time.
        return await saveBuilderDeck(previous, {
          get current() { return savedDeckRef.current; },
          set current(snapshot) {
            const changesKey = snapshot?.name !== savedDeckRef.current?.name;
            savedDeckRef.current = snapshot;
            if (changesKey) invalidateCommanderEditor();
          },
        }, claimsEditor, nextName, data, readSleeve);
      } catch (error) {
        // Refused while this save still owns the editor: ask the user instead of toasting. A
        // refusal after the editor switched decks is rethrown and keeps today's toast
        // (attemptSavedDeckWrite's own SavedDeckChangedError handling, below).
        if (!(error instanceof SavedDeckChangedError) || !claimsEditor() || error.stored === undefined) throw error;
        setSaveConflict({ snapshot: { name: nextName, raw: error.stored } });
        return null;
      }
    });
    if (!saved.ok || saved.value === null) return "refused";
    const after = editorChangedSince(captured);
    if (!after.reloaded) {
      setJustSaved(true);
      if (!after.edited) setDirty(false);
      if (pendingSleeve.current === writtenSleeve) pendingSleeve.current = undefined;
      showNotification({
        title: t("toolbar.savedToastTitle"),
        description: t("toolbar.savedToastDescription", { name: nextName }),
      });
    }
    setSavedDecks(listSavedDecks());
    return after.reloaded || after.edited ? "saved-then-changed" : "saved";
  }, [
    deckName,
    captureEditor,
    editorChangedSince,
    isCommander,
    currentDeck,
    applyDeckToEditor,
    invalidateCommanderEditor,
    format,
    bracket,
    comboDeclaration,
    showNotification,
    t,
  ]);

  // Clone = explicit duplicate. Unlike Save (which renames the current deck in
  // place), this always writes a NEW key and leaves the original untouched.
  const handleClone = useCallback(async () => {
    const captured = captureEditor();
    const sourceAtClick = savedDeckRef.current;
    // The clone's folder is decided at the click:
    // capture it now, before any await lets a Load or rename-Save race this transaction.
    const folderAtClick = sourceAtClick ? getDeckMeta(sourceAtClick.name)?.folderId ?? null : null;
    const base = deckName.trim() || "Untitled Deck";
    const data = serializeSavedDeck(await canonicalizeDeckNames(currentDeck), format, bracket, comboDeclaration);
    const cloned = await attemptSavedDeckWrite("clone", () =>
      withSavedDeckLibrary((txn) => {
        const name = freeDeckName(txn, `${base} copy`, (i) => `${base} copy ${i}`);
        const copy = writeSavedDeckData(txn, name, data);
        stampDeckMeta(txn, name);
        if (sleeve) setDeckSleeve(txn, name, sleeve);
        // A clone lands beside its source: inherit the click-time folder, but start
        // unstarred (the star is a deliberate per-deck pin, not a copyable property).
        // The folder may have been deleted while this transaction waited, so only
        // assign it if it still exists — otherwise the copy would carry a dangling id.
        if (folderAtClick && listFolders().some((f) => f.id === folderAtClick)) {
          setDeckFolder(txn, name, folderAtClick);
        }
        const c = editorChangedSince(captured);
        // An edit alone must also block the claim, or the next Save moves this copy onto
        // the still-open source.
        if (!c.reloaded && !c.edited) {
          savedDeckRef.current = copy;
          invalidateCommanderEditor();
        }
        return copy;
      }),
    );
    if (!cloned.ok) return;
    const cloneName = cloned.value.name;
    setSavedDecks(listSavedDecks());
    showNotification({
      title: t("toolbar.clonedToastTitle"),
      description: t("toolbar.clonedToastDescription", { name: cloneName }),
    });
    const changed = editorChangedSince(captured);
    if (changed.reloaded || changed.edited) return;
    deckIdentityRevision.current += 1;
    setDeckName(cloneName);
    setJustSaved(true);
    setDirty(false);
    pendingSleeve.current = undefined;
  }, [deckName, sleeve, captureEditor, editorChangedSince, currentDeck, format, bracket, comboDeclaration, showNotification, t, invalidateCommanderEditor]);

  useEffect(() => {
    if (!justSaved) return;
    const timer = setTimeout(() => setJustSaved(false), 1500);
    return () => clearTimeout(timer);
  }, [justSaved]);

  // Load opens the deck as stored. Save infers a commander in command-zone formats.
  // Returns whether the load actually replaced the editor. Callers that only fire-and-forget a
  // Load ignore it; resolveSaveConflict's "load" case uses it to tell a genuine load from a bail
  // so it knows whether to continue a pending action.
  const handleLoad = useCallback(async (name: string): Promise<boolean> => {
    // Captured before the precon catalog await: a newer Load/Clone (reloaded) or any edit
    // that marks the deck dirty, including an Import (edited), must win over this Load.
    const captured = captureEditor();
    const parsed = loadSavedDeck(name);
    const stored = captureSavedDeck(name);
    if (!parsed || stored.raw === null) {
      if (!name.startsWith(PRECON_PREFIX)) return false;
      const decks = await loadPreconDeckMap();
      const found = Object.entries(decks ?? {}).find(([, entry]) => PRECON_PREFIX + `${entry.name} (${entry.code})` === name);
      if (!found) return false;
      const [deckId, deckEntry] = found;
      const resolved = repairParsedDeck(preconDeckEntryToParsedDeck(deckEntry));
      const changedAfterPrecon = editorChangedSince(captured);
      if (changedAfterPrecon.reloaded || changedAfterPrecon.edited) return false;
      applyDeckToEditor(resolved);
      setActiveSurface("deck");
      deckIdentityRevision.current += 1;
      setDirty(false);
      setDeckName(`${deckEntry.name} (${deckEntry.code})`);
      savedDeckRef.current = null;
      setSleeve(undefined);
      pendingSleeve.current = undefined;
      setBracket(getPreconBracket(deckId) ?? null);
      setComboDeclaration(UNDECLARED_COMBO);
      return true;
    }
    const persisted = JSON.parse(stored.raw) as ParsedDeck & { format?: string };
    const resolved = repairParsedDeck(parsed);
    const savedFormat = persisted.format
      ? DECK_CONSTRUCTION_FORMATS.find(
          (metadata) => metadata.format.toLowerCase() === persisted.format!.toLowerCase(),
        )?.format
      : undefined;
    applyDeckToEditor(resolved, savedFormat);
    setActiveSurface("deck");
    deckIdentityRevision.current += 1;
    setDirty(false);
    if (savedFormat) {
      onFormatChange(savedFormat);
    } else if (resolved.commander?.length) {
      onFormatChange("Commander");
    }
    setDeckName(name);
    savedDeckRef.current = stored;
    setSleeve(getDeckMeta(name)?.sleeve);
    pendingSleeve.current = undefined;
    setBracket(loadSavedDeckBracket(name));
    setComboDeclaration(loadSavedDeckComboDeclaration(name));
    return true;
  }, [applyDeckToEditor, onFormatChange, captureEditor, editorChangedSince]);

  // Returns the "keepMine" save's outcome, `"loaded"` once "load" actually replaced the editor,
  // or undefined for "dismiss" or a "load" that bailed, so a caller that resolved a conflict
  // raised mid-Save-&-continue can drive the same pending-navigation continuation the Save &
  // continue button itself uses (DeckBuilder.tsx's confirmSaveThen).
  const resolveSaveConflict = useCallback(
    async (choice: SaveConflictChoice): Promise<SaveConflictResolution | undefined> => {
      const conflict = saveConflict;
      setSaveConflict(null);
      if (!conflict) return undefined;
      switch (choice) {
        case "dismiss":
          return undefined;
        case "load":
          return (await handleLoad(conflict.snapshot.name)) ? "loaded" : undefined;
        case "keepMine":
          // Re-base onto the bytes the refusal saw, not a fresh re-read at this click: only then
          // does a further write landing while the dialog was open still win and reopen the
          // dialog, instead of this save silently overwriting it. Skipped when the editor's name
          // has since diverged from the conflict's — that Save is a rename, and the rename rule
          // already leaves the conflicted deck in place.
          if (deckName.trim() === conflict.snapshot.name) savedDeckRef.current = conflict.snapshot;
          return await handleSave();
      }
    },
    [saveConflict, handleLoad, handleSave, deckName],
  );

  const handleLoadRef = useRef(handleLoad);
  handleLoadRef.current = handleLoad;

  useEffect(() => {
    if (!initialDeckName) return;
    void handleLoadRef.current(initialDeckName);
  }, [initialDeckName]);

  // Set a card as commander with three-tier resolution:
  //   1. No commanders yet → add it.
  //   2. One commander and both have partner-family keywords → add as partner
  //      (CR 702.124 / 702.135 — pair stays together).
  //   3. Otherwise → swap: move existing commander(s) back to main and install
  //      the new card as sole commander. This is the swap UX users need when
  //      cycling through legendary creatures to pick the right commander.
  const handleSetCommander = useCallback(
    (card: string | DeckEntry) => {
      const cardName = typeof card === "string" ? card : card.name;
      const printingKey = typeof card === "string" ? undefined : deckEntryPrintingKey(card);
      // The panel passes a name from the engine's current candidate answer; a
      // deck row passes its exact entry and answers to per-name eligibility,
      // so a second copy of a designated card can still be picked from its row.
      const eligible = typeof card === "string"
        ? commanderCandidateNames?.includes(cardName)
        : commanderEligibleNames.has(cardName);
      if (!eligible) return;
      const { identity, revision, commanderTargets: captured } = liveEditor.current;
      // CR 702.124: a second pick joins as a co-commander only when the engine
      // confirms it legally pairs with the existing one; otherwise it swaps. The
      // pairing decision is queried on demand (authoritative at click time) so a
      // stale precomputed value can never misclassify an add as a swap.
      void (async () => {
        let isPartnerAdd = false;
        if (captured.length === 1) {
          try {
            // CR 903.13f(3): an EMPTY list = constructed play, which grants no
            // extra partner ability — so every existing caller keeps today's
            // behaviour and a constructed Commander deck is unaffected.
            // Discharged in phase 8 where it belongs: the DRAFT deckbuilder
            // (`LimitedDeckBuilder`) passes the engine-latched
            // `DraftPlayerView.draft_set_codes`. This call is constructed play,
            // which has no draft behind it, so `[]` is the rules-correct
            // argument here and must stay.
            isPartnerAdd = (
              await commanderPartnerCandidates(captured[0].entry.name, [cardName], [])
            ).includes(cardName);
          } catch {
            return;
          }
        }

        const current = liveEditor.current;
        if (current.identity !== identity || current.revision !== revision
            || !captured.every((target) => isCurrentDeckCardTarget(target, current.commanderTargets))) return;

        // CR 903.3: designation attaches to the single copy taken from main.
        const { main } = current.deck;
        const exact = takeOneCopy(main, card);
        const printingSibling = printingKey === undefined ? undefined : main.find(
          (row) => row.count > 0 && deckEntryPrintingKey(row) === printingKey,
        );
        const taken = exact.selected ? exact : takeOneCopy(main, printingSibling ?? cardName);
        if (typeof card !== "string" && !taken.selected) return;
        const selected = taken.selected ? toCommanderEntry(taken.selected) : cardName;
        const slot = { entry: commanderDeckEntry(selected), id: nextCommanderId.current++ };
        const nextSlots = isPartnerAdd ? [...current.commanderTargets, slot] : [slot];
        const restored = isPartnerAdd ? taken.remainder : current.commanderTargets.reduce(
          (rows, displaced) => addOneCopy(rows, toCommanderEntry(displaced.entry)),
          taken.remainder,
        );
        const nextRevision = revision + 1;
        publishEditor({
          ...current,
          deck: { ...current.deck, main: restored },
          revision: nextRevision,
          commanderTargets: retargetCommanders(nextSlots, identity, nextRevision),
        });
        markDirty();
      })();
    },
    [commanderCandidateNames, commanderEligibleNames, markDirty, publishEditor],
  );

  // Eligibility predicate consulted by each main-deck row. The set is loaded
  // from the engine's format-aware command-zone predicate above.
  const isCommanderEligible = useCallback(
    (name: string) => {
      return commanderEligibleNames.has(name);
    },
    [commanderEligibleNames],
  );

  const handleRemoveCommander = useCallback((card: string | CommanderTarget) => {
    const current = liveEditor.current;
    const target = typeof card === "string"
      ? current.commanderTargets.find(({ entry }) => entry.name === card)
      : card;
    if (!target || !isCurrentDeckCardTarget(target, current.commanderTargets)) return;
    const revision = current.revision + 1;
    const survivors = current.commanderTargets.filter((_, index) => index !== target.index);
    publishEditor({
      ...current,
      deck: { ...current.deck, main: addOneCopy(current.deck.main, toCommanderEntry(target.entry)) },
      revision,
      commanderTargets: retargetCommanders(survivors, current.identity, revision),
    });
    markDirty();
  }, [markDirty, publishEditor]);

  const handleSetSignatureSpell = useCallback((cardName: string) => {
    if (!signatureSpellCandidates?.includes(cardName)) return;
    markDirty();
    setDeck((prev) => {
      const mainWithoutSelected = removeOneCopy(prev.main, cardName);
      if (mainWithoutSelected === prev.main) return prev;
      const prior = prev.signature_spell?.[0];
      const main = prior && prior !== cardName
        ? addOneCopy(mainWithoutSelected, prior)
        : mainWithoutSelected;
      return { ...prev, main, signature_spell: [cardName] };
    });
  }, [markDirty, setDeck, signatureSpellCandidates]);

  const handleRemoveSignatureSpell = useCallback(() => {
    markDirty();
    setDeck((prev) => {
      const signature = prev.signature_spell?.[0];
      if (!signature) return prev;
      return {
        ...prev,
        signature_spell: [],
        main: addOneCopy(prev.main, signature),
      };
    });
  }, [markDirty, setDeck]);

  const setCompanionFromSection = useCallback(
    async (card: string | DeckEntry, fromSection?: "main" | "sideboard") => {
      const cardName = typeof card === "string" ? card : card.name;
      if (!offersDedicatedCompanion || !companionCandidateNames?.includes(cardName)) return;
      const current = liveEditor.current;
      // Do not consume another copy when this card is already in the companion slot.
      if (current.deck.companion === cardName) return;
      const sections: readonly ("main" | "sideboard")[] = fromSection
        ? [fromSection]
        : ["main", "sideboard"];
      const resolvedSection = sections.find(
        (section) => removeOneCopy(current.deck[section], card) !== current.deck[section],
      );
      if (!resolvedSection) return;
      const sourceWithCommander = {
        ...current.deck,
        commander: current.commanderTargets.map(({ entry }) => toCommanderEntry(entry)),
      };
      const swapped = buildCompanionSwapDeck(
        sourceWithCommander,
        card,
        resolvedSection,
      );
      if (!swapped) return;
      // Re-validate the exact resulting deck (with the promoted copy removed
      // from `resolvedSection` and any prior companion returned to `main`) so
      // neither section can leave a duplicate copy or violate CR 702.139a.
      // CR 903.5a: the companion-condition check never enforces starting-deck
      // size, so a sideboard promotion returning the prior companion to main
      // could grow to 101. Refuse a swap that turns a legal deck illegal;
      // decks already illegal keep the condition-only check.
      const captured = captureEditor();
      let eligible = false;
      try {
        const candidates = await companionCandidates({
          ...expandParsedDeck(swapped),
          selected_format: format,
        });
        eligible = candidates.includes(cardName);
        if (eligible && (await evaluateDeckFormatGate(sourceWithCommander, { selectedFormat: format })).compatible) {
          eligible = (await evaluateDeckFormatGate(swapped, { selectedFormat: format })).compatible;
        }
      } catch {
        eligible = false;
      }
      const changed = editorChangedSince(captured);
      if (!eligible || changed.reloaded || changed.edited) return;
      setDeck((prev) => buildCompanionSwapDeck(prev, card, resolvedSection) ?? prev);
      markDirty();
    },
    [
      buildCompanionSwapDeck,
      captureEditor,
      companionCandidateNames,
      editorChangedSince,
      format,
      markDirty,
      offersDedicatedCompanion,
      setDeck,
    ],
  );

  const handleSetCompanion = useCallback(
    (cardName: string) => setCompanionFromSection(cardName),
    [setCompanionFromSection],
  );

  const handleSetAsCompanion = useCallback(
    (entry: DeckEntry, section: "main" | "sideboard") => setCompanionFromSection(entry, section),
    [setCompanionFromSection],
  );

  const isCompanionEligible = useCallback(
    (name: string, section: "main" | "sideboard" = "main") => {
      if (!offersDedicatedCompanion || deck.companion === name) return false;
      return companionEligibilityAnswer?.request === candidateRequest
        && companionEligibilityAnswer[section].has(name);
    },
    [candidateRequest, companionEligibilityAnswer, deck.companion, offersDedicatedCompanion],
  );

  const handleRemoveCompanion = useCallback(() => {
    if (!liveEditor.current.deck.companion) return;
    markDirty();
    setDeck((prev) => {
      if (!prev.companion) return prev;
      return {
        ...prev,
        companion: undefined,
        main: addOneCopy(prev.main, prev.companion),
      };
    });
  }, [markDirty, setDeck]);

  // Card metadata supplies CMCs; the engine supplies color identities.
  const cmcValues: number[] = [];
  for (const entry of deck.main) {
    const card = cardDataCache.get(entry.name);
    if (card) {
      for (let i = 0; i < entry.count; i++) {
        cmcValues.push(card.cmc);
      }
    }
  }
  const colorDistribution = compatibility?.color_distribution ?? [];
  // CR 903.4b: the commanders' identity is shown only for the request it answers, so an edit
  // never shows the previous deck's identity beside the new commanders. It stays empty while
  // the current request is pending, and after it fails.
  const commanderColorIdentity = compatibilityAnswer?.request === currentDeck
    && compatibilityAnswer.format === format
    ? compatibilityAnswer.result.commander_color_identity ?? []
    : [];

  const cardCounts = countDeckEntriesByName(deck.main);
  for (const commander of commanders) {
    cardCounts.set(commander, (cardCounts.get(commander) ?? 0) + 1);
  }
  for (const signatureSpell of deck.signature_spell ?? []) {
    cardCounts.set(signatureSpell, (cardCounts.get(signatureSpell) ?? 0) + 1);
  }

  // Engine-driven validation — duplicate legality, color identity, and deck size
  // all come from evaluateDeckCompatibility (selected_format_reasons).
  const warnings: string[] = [
    ...(compatibility?.selected_format_reasons ?? []),
  ];
  // CR 702.139a: Warn if a companion card is also in the main deck (likely import error)
  if (deck.companion && deck.main.some((e) => e.name === deck.companion)) {
    warnings.push(t("warnings.companionInMain", { name: deck.companion }));
  }

  return {
    // State
    sleeve,
    sleeveEditorIdentity: deckIdentityRevision.current,
    handleSleeveChange,
    deck,
    searchResults,
    deckName,
    bracket,
    comboDeclaration,
    handleComboDeclarationChange,
    savedDecks,
    justSaved,
    setJustSaved,
    commanders,
    commanderTargets,
    activeSurface,
    setActiveSurface,
    deckView,
    setDeckView,
    groupMode,
    setGroupMode,
    dirty,
    cardDataCache,
    compatibility,
    artOverrides,
    listContextMenu,
    setListContextMenu,
    listPickerCard,
    setListPickerCard,
    // Derived
    currentDeck,
    isCommander,
    deckSizeRule,
    estimate,
    auditEmptyReason,
    signals,
    signalsEmptyReason,
    cmcValues,
    colorDistribution,
    commanderColorIdentity,
    cardCounts,
    warnings,
    // Handlers
    handleListContextMenu,
    handleListChooseArt,
    handleListClearOverride,
    handleOpenArtPicker,
    handleScrollToCard,
    handleSearchResults,
    handleSearchTrigger,
    handleAddCard,
    handleRemoveCard,
    handleAddSupplementary,
    handleRemoveSupplementary,
    handleIncrementCard,
    canIncrement,
    handleMoveCard,
    handleChangePrinting,
    handleResetPrinting,
    handleImport,
    handleDeckNameChange,
    handleFormatChange,
    handleBracketChange,
    handleSave,
    handleClone,
    handleLoad,
    saveConflict,
    resolveSaveConflict,
    handleSetCommander,
    isCommanderEligible,
    commanderCandidateNames,
    handleRemoveCommander,
    signatureSpellCandidates,
    companionCandidateNames,
    handleSetSignatureSpell,
    handleRemoveSignatureSpell,
    offersDedicatedCompanion,
    isCompanionEligible,
    handleSetCompanion,
    handleSetAsCompanion,
    handleRemoveCompanion,
  };
}
