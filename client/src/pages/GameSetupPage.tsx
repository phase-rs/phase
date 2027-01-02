import { useCallback, useEffect, useMemo, useReducer, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useLocation, useNavigate, useSearchParams } from "react-router";

import type { FormatConfig, FormatGroup, GameFormat, MatchType } from "../adapter/types";
import { U8_MAX } from "../adapter/types";
import {
  formatMetadata,
  formatSuppliesDeck,
  isArchenemyFamilyFormat,
  isPlanechaseFamilyFormat,
  isSetupFormat,
  SETUP_FORMATS,
} from "../data/formatRegistry";
import { useAudioContext } from "../audio/useAudioContext";
import { loopDetectionModeToQuery } from "../game/loopDetectionMode";
import { ScreenChrome } from "../components/chrome/ScreenChrome";
import { AiOpponentConfig } from "../components/menu/AiOpponentConfig";
import { HordeDeckSelector } from "../components/setup/HordeDeckSelector";
import { hordeMinimumPlayers } from "../data/challengeDeckRegistry";
import type { ChallengeDeck } from "../adapter/types";
import {
  catalogRequestKey,
  useAiDeckCatalog,
  useSettledAiCatalog,
} from "../services/aiDeckCatalog";
import { PileSourceChoice } from "../components/menu/PileSourceChoice";
import { DuelDeckPicker } from "../components/menu/DuelDeckPicker";
import { FormatPicker } from "../components/menu/FormatPicker";
import { MenuParticles } from "../components/menu/MenuParticles";
import { MenuPanel, MenuShell } from "../components/menu/MenuShell";
import { MyDecks, StatusBadge } from "../components/menu/MyDecks";
import { IntegerField } from "../components/ui/IntegerField";
import { ModalPanelShell } from "../components/ui/ModalPanelShell";
import {
  getRepresentativeDeckVisual,
  getDeckCardCount,
  getDeckColorIdentityPips,
} from "../components/menu/deckHelpers";
import { ManaSymbol } from "../components/mana/ManaSymbol";
import { cappedMatchType, useBestOfThreeCeiling } from "../components/lobby/HostSetup";
import { menuButtonClass } from "../components/menu/buttonStyles";
import {
  ACTIVE_DECK_KEY,
  isRandomDeckSelection,
  loadSavedDeckBracket,
  touchDeckPlayed,
  type SavedDeckSnapshot,
} from "../constants/storage";
import { withSavedDeckLibraryOrSkip } from "../services/savedDeckTransaction";
import { useCardImage } from "../hooks/useCardImage";
import { preconFormat } from "../hooks/useDecks";
import { BRACKET_LABEL } from "../types/bracket";
import { effectiveAiDifficulty, isDeckCedhLegal } from "../services/cedhLock";
import { canAttemptNativeEngine } from "../services/nativeEngine";
import { FORMAT_DEFAULTS } from "../stores/multiplayerStore";
import { usePreferencesStore } from "../stores/preferencesStore";
import { useCardDataStore } from "../stores/cardDataStore";
import { launchAiGame } from "../services/aiGameLaunch";
import { preconDeckCatalogId } from "../services/deckCatalog";
import type { DuelDeckHalf } from "../services/duelDecks";
import { savePreconDeck } from "../services/preconDecks";
import { attemptSavedDeckWrite } from "../services/savedDeckWriteFailure";
import type { DeckCompatibilityResult } from "../services/deckCompatibility";
import { DEFAULT_PILE_CHOICE, pileSourceParam, type PileChoice } from "../services/pileSource";

// --- Format trigger styling ---
//
// The trigger is the same chip primitive that LobbyView already uses
// (bg-black/18 ring-1 ring-white/10 + kicker label + value). Group color
// shows up only as a small accent dot — the system rule is tone-on-fill
// or tone-on-text, never tone-on-border, so a tinted-border chip would
// have been a one-off here. Format selection opens the rich FormatPicker
// modal; the chip is just the trigger.

const GROUP_DOT_TONE: Record<FormatGroup, string> = {
  Constructed: "bg-indigo-300",
  Commander: "bg-amber-300",
  Limited: "bg-emerald-300",
  Multiplayer: "bg-emerald-300",
};

function setupDefaults(format: GameFormat): FormatConfig | null {
  const metadata = formatMetadata(format);
  if (!metadata || !isSetupFormat(metadata)) return null;
  return metadata.default_config;
}

// --- Component ---

export function GameSetupPage() {
  const { t } = useTranslation(["game", "common"]);
  const navigate = useNavigate();
  const location = useLocation();
  const [searchParams] = useSearchParams();
  useAudioContext("menu");

  // Warm the shared card DB on mount so deck compat checks below are instant.
  // Idempotent — a no-op if the menu already warmed; closes the deep-link hole
  // when navigating straight to /setup.
  const cardStatus = useCardDataStore((s) => s.status);
  useEffect(() => {
    void useCardDataStore.getState().warm();
  }, []);

  // Format picker modal -- opened by the hero chip below the title. Mobile
  // gets a full-screen sheet via <ModalPanelShell>; desktop centers it.
  const [formatPickerOpen, setFormatPickerOpen] = useState(false);
  const formatPickerTriggerRef = useRef<HTMLButtonElement>(null);
  const [duelDecksOpen, setDuelDecksOpen] = useState(false);
  // The picker reads the saved copies as it renders.
  const [, refreshShownCopies] = useReducer((count: number) => count + 1, 0);
  // Bumped by every matchup pick, by closing the picker and by leaving the page, so a
  // pick whose save finishes after any of them no longer applies.
  const duelDeckRequest = useRef(0);
  useEffect(() => {
    return () => {
      duelDeckRequest.current += 1;
    };
  }, []);

  // Format & config state
  const [selectedFormat, setSelectedFormat] = useState<GameFormat | null>(null);
  const [formatConfig, setFormatConfig] = useState<FormatConfig | null>(null);
  const [playerCount, setPlayerCount] = useState(2);
  const [matchType, setMatchType] = useState<MatchType>("Bo1");
  const ceiling = useBestOfThreeCeiling(formatConfig?.format ?? null);
  const effectiveMatchType = cappedMatchType(matchType, ceiling);
  const bo3Disabled = playerCount !== 2 || ceiling !== "Bo3";
  // CR 733.2a: combo (infinite-loop) detector opt-in, chosen here at creation and
  // immutable once the game starts. Available at every player count.
  const loopDetection = usePreferencesStore((s) => s.lastLoopDetection);
  const setLoopDetection = usePreferencesStore((s) => s.setLastLoopDetection);
  const [activeDeckName, setActiveDeckName] = useState<string | null>(null);
  // We only ever read the active deck's compat (see `selectedCompat` below),
  // so MyDecks pushes up just that one entry instead of the entire map. Holding
  // the full map here previously caused a re-render every time *any* deck's
  // compat scanner result arrived — ~10/sec storm on the deck-select screen.
  const [selectedCompat, setSelectedCompat] = useState<DeckCompatibilityResult | null>(null);
  const [firstPlayer, setFirstPlayer] = useState<"random" | "play" | "draw">("random");
  const [legalAiDeckCount, setLegalAiDeckCount] = useState<number | null>(null);
  // One legal-catalog analysis shared by the AI seats and the human pool's
  // bracket base (per-deck legality + bracket estimates run sequentially, so a
  // second call would double the "Analyzing decks" pass).
  const aiCatalog = useAiDeckCatalog({
    selectedFormat: formatConfig?.format,
    selectedMatchType: effectiveMatchType,
  });
  // Last settled catalog for the human pool, bound to the format/match
  // request that produced it: inventory rescans within the same request keep
  // the previous legal universe until the fresh one lands, while a parameter
  // change (or a failed new request) exposes nothing rather than a stale
  // differently-keyed snapshot.
  const settledAiCatalog = useSettledAiCatalog(
    aiCatalog,
    catalogRequestKey(formatConfig?.format, effectiveMatchType),
  );
  const [pile, setPile] = useState<PileChoice>(DEFAULT_PILE_CHOICE);
  // A pile is picked for one format; any format change returns to the default pile.
  const [pileFormat, setPileFormat] = useState(selectedFormat);
  if (pileFormat !== selectedFormat) {
    setPileFormat(selectedFormat);
    setPile(DEFAULT_PILE_CHOICE);
  }
  // The reason is the shown history entry's: Back and Forward between two setup
  // entries keep this page mounted. A format pick hides it until the entry changes.
  const [reasonHidden, setReasonHidden] = useState(false);
  const [reasonKey, setReasonKey] = useState(location.key);
  if (reasonKey !== location.key) {
    setReasonKey(location.key);
    setReasonHidden(false);
  }
  const setupError = reasonHidden
    ? null
    : (location.state as { setupError?: string } | null)?.setupError ?? null;

  // Preferences (persisted)
  const lastFormat = usePreferencesStore((s) => s.lastFormat);
  const lastMatchType = usePreferencesStore((s) => s.lastMatchType);
  const lastPlayerCount = usePreferencesStore((s) => s.lastPlayerCount);
  const setLastFormat = usePreferencesStore((s) => s.setLastFormat);
  const setLastMatchType = usePreferencesStore((s) => s.setLastMatchType);
  const setLastPlayerCount = usePreferencesStore((s) => s.setLastPlayerCount);
  const hordeChallengeDeck = usePreferencesStore((s) => s.hordeChallengeDeck);
  const setHordeChallengeDeck = usePreferencesStore((s) => s.setHordeChallengeDeck);

  // Restore last session on mount
  useEffect(() => {
    setActiveDeckName(localStorage.getItem(ACTIVE_DECK_KEY));

    // Allow direct format entry via ?format= search param
    const fmtParam = searchParams.get("format") as GameFormat | null;
    if (fmtParam && setupDefaults(fmtParam)) {
      applyFormat(fmtParam);
      return;
    }

    // Restore last-used format, or default to Commander
    const restoredLastFormat = lastFormat && setupDefaults(lastFormat) ? lastFormat : null;
    const fmt = restoredLastFormat ?? "Commander";
    const defaults = setupDefaults(fmt) ?? FORMAT_DEFAULTS.Commander;
    setSelectedFormat(fmt);
    setFormatConfig(defaults);
    // A co-Horde pick (e.g. Two Towers) stored from a prior session needs its
    // extra seats even if the saved count predates the pick.
    const restoredCount = restoredLastFormat ? lastPlayerCount : defaults.min_players;
    const restoreFloor =
      fmt === "Horde" ? hordeMinimumPlayers(usePreferencesStore.getState().hordeChallengeDeck) : 0;
    setPlayerCount(Math.max(restoredCount, restoreFloor));
    setMatchType(restoredLastFormat ? lastMatchType : "Bo1");
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  // A picked archenemy seat strands when the table shrinks below it. Clamp to
  // the last seat (an AI seat in solo play), preserving the "someone else is
  // the archenemy" intent rather than silently handing the role to the player.
  // Guarded on the comparison so it settles after one correction.
  useEffect(() => {
    if (!formatConfig || !isArchenemyFamilyFormat(formatConfig.format)) return;
    const seat = formatConfig.archenemy_player ?? 0;
    if (seat >= playerCount) {
      setFormatConfig({ ...formatConfig, archenemy_player: playerCount - 1 });
    }
  }, [formatConfig, playerCount]);

  function applyFormat(format: GameFormat) {
    const defaults = setupDefaults(format);
    if (!defaults) return;
    setSelectedFormat(format);
    setFormatConfig(defaults);
    // The picked challenge deck may need co-Horde seats above the format's
    // own range — the engine rejects undersized tables, so fold the deck's
    // minimum into the fresh count rather than starting stranded.
    const deckFloor =
      format === "Horde"
        ? hordeMinimumPlayers(usePreferencesStore.getState().hordeChallengeDeck)
        : defaults.min_players;
    const count = Math.max(defaults.min_players, deckFloor);
    setPlayerCount(count);
    setLastFormat(format);
    setLastPlayerCount(count);
    if (count !== 2) {
      setMatchType("Bo1");
      setLastMatchType("Bo1");
    }
    setReasonHidden(true);
  }

  function handleHordeDeckChange(deck: ChallengeDeck) {
    setHordeChallengeDeck(deck);
    // Same stranded-table guard when the pick changes mid-setup: a co-Horde
    // deck needs extra seats the spinner would otherwise leave short.
    const minimum = hordeMinimumPlayers(deck);
    if (playerCount < minimum) {
      setPlayerCount(minimum);
      setLastPlayerCount(minimum);
      if (minimum !== 2) {
        setMatchType("Bo1");
        setLastMatchType("Bo1");
      }
    }
  }

  // useCallback so the prop identity passed to MyDecks/SavedDeckTile2 stays
  // stable across this component's re-renders. Without it, every commit here
  // creates fresh closures, which React 19's profiler explicitly flags on
  // SavedDeckTile2 as `onTileClick`/`onEditDeck` "Referentially unequal
  // function closure" — causing all visible deck tiles to re-render on every
  // parent commit.
  const handleSelectDeck = useCallback((name: string) => {
    setActiveDeckName(name);
    localStorage.setItem(ACTIVE_DECK_KEY, name);
  }, []);

  const handleEditDeck = useCallback(
    (name: string) => {
      const returnTo = `${location.pathname}${location.search}`;
      const formatParam = selectedFormat ? `&format=${selectedFormat.toLowerCase()}` : "";
      navigate(
        `/deck-builder?deck=${encodeURIComponent(name)}${formatParam}&returnTo=${encodeURIComponent(returnTo)}`,
      );
    },
    [location.pathname, location.search, navigate, selectedFormat],
  );

  function closeDuelDecks() {
    duelDeckRequest.current += 1;
    setDuelDecksOpen(false);
  }

  /** Set the table up as a Duel Decks match: the picked half for the player, the other for the AI. */
  async function handleDuelDeckPick(
    chosen: DuelDeckHalf,
    opposing: DuelDeckHalf,
    shownCopy: SavedDeckSnapshot,
  ) {
    const format = preconFormat(chosen.deck);
    if (!format) return;
    const request = ++duelDeckRequest.current;
    // "keep": a copy the player already has may carry their own edits. The picker says it is
    // used, so the pick only goes through if the library still holds the copy it spoke of.
    const saved = await attemptSavedDeckWrite("save", () =>
      savePreconDeck(shownCopy.name, chosen.deck, { type: "keep", expected: shownCopy }),
    );
    if (request !== duelDeckRequest.current) return;
    if (!saved.ok) {
      // The library may have changed while the pick waited: show the copies it holds now.
      refreshShownCopies();
      return;
    }
    handleSelectDeck(shownCopy.name);
    applyFormat(format);
    // The published lists have no sideboard, which the engine requires for best of three.
    setMatchType("Bo1");
    setLastMatchType("Bo1");
    usePreferencesStore.getState().setAiSeatDeckId(0, preconDeckCatalogId(opposing.deckId));
    closeDuelDecks();
  }

  const handleStartAI = () => {
    if (!formatConfig) return;
    if (isPlanechaseFamilyFormat(formatConfig.format)) return;
    // Fixed-deck formats (Momir's Madness) supply the deck automatically, so an
    // active deck is not required to start.
    const suppliesDeck = formatSuppliesDeck(formatConfig.format);
    if (!activeDeckName && !suppliesDeck) return;
    if (!pile.legal) return;
    if (activeDeckName && !isRandomDeckSelection(activeDeckName)) void withSavedDeckLibraryOrSkip((txn) => touchDeckPlayed(txn, activeDeckName), "run-unguarded");
    // Snapshot the per-seat AI config from preferences into the active-game
    // record. `AiOpponentConfig`'s `ensureAiSeatCount` effect normally syncs
    // the seat list before the user can click Start, but we re-invoke it
    // here defensively — zustand setters are synchronous, so this is a
    // no-op when the effect already ran and a correctness guarantee if the
    // click beat the effect to the commit boundary.
    const opponentCount = Math.max(1, playerCount - 1);
    const prefs = usePreferencesStore.getState();
    prefs.ensureAiSeatCount(opponentCount);
    const prefSeats = usePreferencesStore.getState().aiSeats.slice(0, opponentCount);
    // cEDH is a table-wide toggle, not a per-seat difficulty: when it's on,
    // every seat's engine difficulty resolves to "CEDH" (the per-seat value is
    // preserved in prefs for when cEDH is turned off).
    const cedhMode = prefs.cedhMode;
    const aiSeats = prefSeats.map((s) => ({
      difficulty: effectiveAiDifficulty(s.difficulty, cedhMode),
      deckId: s.deckId === "Random" ? null : s.deckId,
    }));
    const headDifficulty = aiSeats[0]?.difficulty ?? "Medium";
    // Clamp a stranded archenemy seat at the submit boundary too: the
    // effect above normally corrects it live, but a click that beats the
    // effect to the commit boundary must not submit a past-the-edge seat.
    const submitConfig =
      isArchenemyFamilyFormat(formatConfig.format) &&
      (formatConfig.archenemy_player ?? 0) >= playerCount
        ? { ...formatConfig, archenemy_player: playerCount - 1 }
        : formatConfig;
    // The native server owns a fresh AI session and v1 deliberately has no
    // resume contract. Preserve the existing pointer only for the WASM route.
    const first = firstPlayer === "random" ? undefined : firstPlayer;
    const pileName = pileSourceParam(pile.source);
    const firstParam = first ? `&first=${first}` : "";
    // CR 733.2a: carry the creation-time combo-detector opt-in into the game URL;
    // GamePage projects it onto the local MatchConfig. Omitted = Off (engine default).
    const loopMode = loopDetectionModeToQuery(loopDetection);
    const loopParam = loopMode ? `&loop=${loopMode}` : "";
    // Horde: carry the picked challenge deck in the URL so it survives reload and
    // lands in the saved game record. GamePage applies it to the FormatConfig via
    // `withChallengeDeck` (which applies that deck's whole engine-resolved
    // configuration: HordeRuleset plus survivor deck-shape axes).
    const hordeDeckParam =
      formatConfig.format === "Horde" ? `&hordeDeck=${hordeChallengeDeck}` : "";
    const pileParam = pileName ? `&pile=${encodeURIComponent(pileName)}` : "";
    // The URL carries the format NAME only, so the edited config (starting
    // life) has to ride along out-of-band or GamePage re-derives it from
    // `FORMAT_DEFAULTS` and silently discards the edit. Router state — the
    // same channel `useBroker` uses — rather than a URL param, because the
    // native-engine route above deliberately writes no resume pointer.
    launchAiGame(navigate, {
      formatConfig: submitConfig,
      resume: !canAttemptNativeEngine(prefs.nativeEngineEnabled) || first
        ? { difficulty: headDifficulty, aiSeats, pile: pileName ?? undefined, first }
        : null,
      query: `difficulty=${headDifficulty}&format=${formatConfig.format}&players=${playerCount}&match=${effectiveMatchType.toLowerCase()}${loopParam}${firstParam}${pileParam}${hordeDeckParam}`,
    });
  };

  // Sidebar deck preview. `selectedCompat` is now state pushed up from MyDecks
  // (active-deck-only) rather than derived from a full compatibilities map.
  // Fixed-deck formats (Momir's Madness) supply both the player's deck and the
  // AI seats automatically (the engine synthesizes them), so the deck-selection
  // and AI-deck-availability gates do not apply.
  const suppliesDeck = selectedFormat ? formatSuppliesDeck(selectedFormat) : false;
  const formatSupportsAi = !isPlanechaseFamilyFormat(selectedFormat);
  const noDeckSelected = !suppliesDeck && !activeDeckName;
  const deckBlockedForSelectedFormat =
    !suppliesDeck && !isRandomDeckSelection(activeDeckName) && selectedCompat?.selected_format_compatible === false;
  // Horde: the AI seat plays the engine-supplied challenge deck (the Horde deck
  // is injected at game load), so — like a fixed-deck format — the user is not
  // required to provide a legal AI deck. Without this, the AI-deck catalog's
  // known-format filter drops every deck (none is tagged "Horde") and Start is
  // wrongly disabled.
  const aiDeckSuppliedByEngine = selectedFormat === "Horde";
  const noLegalAiDecks =
    !suppliesDeck && !aiDeckSuppliedByEngine && legalAiDeckCount === 0;
  // Block start only while the card DB is actively loading — not on `error`/`idle`,
  // since initializeGame awaits ensureCardDb itself and an errored warm must not
  // trap the user on this screen.
  const cardDataLoading = cardStatus === "loading";
  const cannotStartAi =
    !formatSupportsAi || noDeckSelected || deckBlockedForSelectedFormat || noLegalAiDecks || cardDataLoading || !pile.legal;

  // cEDH warning: shown when the human deck is not bracket 5 but the table is
  // in cEDH mode (all AI play cEDH).
  const cedhMode = usePreferencesStore((s) => s.cedhMode);
  const randomDeckSelected = isRandomDeckSelection(activeDeckName);
  const humanDeckBracket = activeDeckName && !randomDeckSelected ? loadSavedDeckBracket(activeDeckName) : null;
  const showCedhWarning =
    activeDeckName !== null &&
    !randomDeckSelected &&
    cedhMode &&
    !isDeckCedhLegal(humanDeckBracket);
  const representativeVisual = useMemo(
    () => (activeDeckName && !isRandomDeckSelection(activeDeckName) ? getRepresentativeDeckVisual(activeDeckName) : null),
    [activeDeckName],
  );
  const deckCardCount = useMemo(
    () => (activeDeckName && !isRandomDeckSelection(activeDeckName) ? getDeckCardCount(activeDeckName) : 0),
    [activeDeckName],
  );
  const { src: deckArtSrc, advanceFailedSource: advanceFailedDeckArtSource } = useCardImage(
    representativeVisual?.name ?? "",
    { size: "art_crop", sourcePrinting: representativeVisual?.sourcePrinting },
  );
  const colorPips = getDeckColorIdentityPips(selectedCompat?.color_identity ?? null);

  return (
    <div className="menu-scene relative flex min-h-screen flex-col overflow-hidden">
      <MenuParticles />
      <ScreenChrome onBack={() => navigate("/")} />
      <div className="menu-scene__vignette" />
      <div className="menu-scene__sigil menu-scene__sigil--left" />
      <div className="menu-scene__sigil menu-scene__sigil--right" />
      <div className="menu-scene__haze" />

      <MenuShell
        eyebrow={t("gameSetup.eyebrow")}
        title={t("gameSetup.title")}
        layout="stacked"
        aside={(() => {
          const meta = selectedFormat ? formatMetadata(selectedFormat) : null;
          const dotTone = meta ? GROUP_DOT_TONE[meta.group] : "bg-white/30";
          return (
            <div className="flex justify-center">
              <button
                ref={formatPickerTriggerRef}
                type="button"
                onClick={() => setFormatPickerOpen(true)}
                aria-haspopup="dialog"
                aria-expanded={formatPickerOpen}
                aria-label={
                  meta
                    ? t("gameSetup.formatChip.ariaLabel", { label: meta.label, group: meta.group })
                    : t("gameSetup.formatChip.ariaLabelEmpty")
                }
                className="group flex min-h-[48px] items-center gap-3 rounded-[8px] border border-white/10 bg-slate-950/72 px-4 py-2.5 transition-colors hover:border-white/20 hover:bg-slate-900/88"
              >
                <span className="text-[0.62rem] font-medium uppercase tracking-[0.22em] text-slate-500">
                  {t("gameSetup.formatChip.kicker")}
                </span>
                <span className="flex items-center gap-2">
                  <span
                    className={`h-2 w-2 rounded-full ${dotTone}`}
                    aria-hidden="true"
                  />
                  <span className="text-base font-medium text-white">
                    {meta?.label ?? t("gameSetup.formatChip.choosePlaceholder")}
                  </span>
                </span>
                <svg
                  xmlns="http://www.w3.org/2000/svg"
                  viewBox="0 0 20 20"
                  fill="currentColor"
                  className="h-4 w-4 text-slate-500 transition-colors group-hover:text-slate-300"
                  aria-hidden="true"
                >
                  <path
                    fillRule="evenodd"
                    d="M5.23 7.21a.75.75 0 0 1 1.06.02L10 11.06l3.71-3.83a.75.75 0 1 1 1.08 1.04l-4.25 4.39a.75.75 0 0 1-1.08 0L5.21 8.27a.75.75 0 0 1 .02-1.06Z"
                    clipRule="evenodd"
                  />
                </svg>
              </button>
            </div>
          );
        })()}
      >
        {/* `grid-cols-1` (= minmax(0,1fr)) is REQUIRED at mobile: without an
            explicit base template the grid falls back to an auto column that
            sizes to the deck grid's min-content (~628px) and overflows the
            viewport (clipped by the scene's overflow-hidden). The md template
            takes over for the deck-grid + sidebar split — splitting at md
            (768px) rather than lg keeps tablets on the compact 280px sidebar
            instead of ballooning the deck-preview art into a full-width hero. */}
        <div className="grid w-full grid-cols-1 gap-6 md:grid-cols-[minmax(0,1fr)_280px]">
          {/* Deck grid */}
          <MyDecks
            mode="select"
            selectedFormat={selectedFormat ?? undefined}
            selectedMatchType={effectiveMatchType}
            onSelectDeck={handleSelectDeck}
            onEditDeck={handleEditDeck}
            activeDeckName={activeDeckName}
            randomSelectionMode="defer"
            bare
            onActiveDeckCompatChange={setSelectedCompat}
            aiCatalog={settledAiCatalog}
          />

          {/* Sidebar */}
          <div className="order-first md:sticky md:top-8 md:order-last md:self-start">
            <MenuPanel className="flex flex-col gap-4 px-4 py-4">
              {setupError && (
                <div
                  role="alert"
                  className="rounded-lg border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-xs text-amber-200 [overflow-wrap:anywhere]"
                >
                  {setupError}
                </div>
              )}

              {/* Primary CTA — single dominant action on this page */}
              <button
                onClick={handleStartAI}
                disabled={cannotStartAi}
                className={menuButtonClass({
                  tone: "emerald",
                  size: "lg",
                  disabled: cannotStartAi,
                  // No `whitespace-nowrap`: the "Start Match (N opponents)" label
                  // grows with player count and would overflow the fixed 280px
                  // sidebar track, forcing page-wide horizontal scroll. Allow it
                  // to wrap within the column instead.
                  className: "w-full px-6 text-center",
                })}
              >
                {playerCount > 2
                  ? t("gameSetup.startMatchWithOpponents", { count: playerCount - 1 })
                  : t("gameSetup.startMatch")}
              </button>

              {/* Separator */}
              <div className="border-t border-white/8" />

              {/* Deck preview */}
              {randomDeckSelected ? (
                <div>
                  <div className="flex aspect-[5/3] items-center justify-center overflow-hidden rounded-xl border border-indigo-300/25 bg-indigo-500/10">
                    <div className="flex h-16 w-16 items-center justify-center rounded-full bg-black/30 text-indigo-100 ring-1 ring-indigo-200/25">
                      <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="currentColor" className="h-8 w-8">
                        <path d="M5.75 3.5a3.25 3.25 0 0 0-3.25 3.25.75.75 0 0 0 1.5 0A1.75 1.75 0 0 1 5.75 5h6.69l-1.22 1.22a.75.75 0 1 0 1.06 1.06l2.5-2.5a.75.75 0 0 0 0-1.06l-2.5-2.5a.75.75 0 1 0-1.06 1.06L12.44 3.5H5.75Zm8.25 9.75A1.75 1.75 0 0 1 12.25 15H5.56l1.22-1.22a.75.75 0 1 0-1.06-1.06l-2.5 2.5a.75.75 0 0 0 0 1.06l2.5 2.5a.75.75 0 0 0 1.06-1.06L5.56 16.5h6.69a3.25 3.25 0 0 0 3.25-3.25.75.75 0 0 0-1.5 0Z" />
                      </svg>
                    </div>
                  </div>
                  <div className="mt-3">
                    <h3 className="text-base font-semibold text-white">
                      {t("gameSetup.deckPreview.randomTitle")}
                    </h3>
                    <p className="mt-1 text-xs leading-5 text-slate-400">
                      {t("gameSetup.deckPreview.randomDescription")}
                    </p>
                  </div>
                </div>
              ) : activeDeckName ? (
                <div>
                  <div className="aspect-[5/3] overflow-hidden rounded-xl bg-gray-800">
                    {deckArtSrc ? (
                      <img
                        src={deckArtSrc}
                        alt=""
                        className="h-full w-full object-cover"
                        onError={() => advanceFailedDeckArtSource?.(deckArtSrc)}
                      />
                    ) : (
                      <div className="h-full w-full animate-pulse bg-gray-800" />
                    )}
                  </div>
                  <div className="mt-3 flex items-center gap-2">
                    <h3 className="line-clamp-4 min-w-0 flex-1 break-words text-base font-semibold text-white">
                      {activeDeckName}
                    </h3>
                    <button
                      type="button"
                      onClick={() => handleEditDeck(activeDeckName)}
                      className="flex h-7 w-7 shrink-0 items-center justify-center rounded-full bg-black/30 text-gray-300 transition-colors hover:bg-indigo-600 hover:text-white"
                      title={t("gameSetup.deckPreview.editDeck", { name: activeDeckName })}
                      aria-label={t("gameSetup.deckPreview.editDeck", { name: activeDeckName })}
                    >
                      <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="currentColor" className="h-3.5 w-3.5">
                        <path d="M11.013 1.427a1.75 1.75 0 0 1 2.474 2.474L6.226 11.16a2.25 2.25 0 0 1-.892.547l-2.115.705a.5.5 0 0 1-.632-.632l.705-2.115a2.25 2.25 0 0 1 .547-.892l7.174-7.346Z" />
                        <path d="M3.75 13.5a.75.75 0 0 0 0 1.5h8.5a.75.75 0 0 0 0-1.5h-8.5Z" />
                      </svg>
                    </button>
                  </div>
                  <div className="mt-1 flex items-center gap-2">
                    {colorPips && (
                      <div className="flex items-center gap-1 rounded-full bg-black/35 px-1.5 py-1 ring-1 ring-white/10">
                        {colorPips.map((color) => (
                          <ManaSymbol key={color} shard={color} size="xs" />
                        ))}
                      </div>
                    )}
                    <span className="text-xs text-gray-300">{t("gameSetup.deckPreview.cardCount", { count: deckCardCount })}</span>
                  </div>
                  {selectedCompat && (
                    <div className="mt-2 flex flex-wrap gap-1">
                      {selectedCompat.standard.compatible && <StatusBadge label="STD" active />}
                      {selectedCompat.commander.compatible && <StatusBadge label="CMD" active />}
                      {selectedCompat.bo3_ready && <StatusBadge label="BO3" active />}
                      {selectedCompat.unknown_cards.length > 0 && (
                        <span
                          className="rounded bg-amber-500/80 px-1.5 py-0.5 text-[10px] font-semibold uppercase tracking-wider text-black"
                          title={t("gameSetup.deckPreview.unknownCardsTitle", {
                            cards: selectedCompat.unknown_cards.join("\n"),
                          })}
                        >
                          {t("gameSetup.deckPreview.unknownBadge", {
                            count: selectedCompat.unknown_cards.length,
                          })}
                        </span>
                      )}
                    </div>
                  )}
                  {deckBlockedForSelectedFormat && (
                    <div className="mt-3 rounded-lg border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-xs text-amber-200">
                      {selectedCompat.selected_format_reasons[0]
                        ?? t("gameSetup.deckNotLegal", { format: selectedFormat })}
                    </div>
                  )}

                  {showCedhWarning && (
                    <div
                      role="alert"
                      className="mt-3 rounded-lg border border-yellow-500/30 bg-yellow-500/10 px-3 py-2 text-xs text-yellow-200"
                    >
                      {t("gameSetup.cedhWarning", {
                        bracket:
                          humanDeckBracket !== null
                            ? `${humanDeckBracket} (${BRACKET_LABEL[humanDeckBracket]})`
                            : t("gameSetup.cedhWarningUntagged"),
                      })}
                    </div>
                  )}
                </div>
              ) : (
                <div className="flex aspect-[5/3] flex-col items-center justify-center rounded-xl border border-dashed border-white/10 bg-black/12 text-center">
                  <svg aria-hidden="true" viewBox="0 0 24 24" className="h-10 w-10 fill-current text-slate-600">
                    <path d="M7 3h9a2 2 0 0 1 2 2v11a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2Zm1 3v9h7V6H8Zm-2 15h11v-2H6v2Z" />
                  </svg>
                  <p className="mt-2 text-sm text-slate-500">{t("gameSetup.selectDeckPrompt")}</p>
                </div>
              )}

              {/* Separator */}
              <div className="border-t border-white/8" />

              {/* Config */}
              {formatConfig && (
                <div className="flex flex-col gap-3">
                  <label className="flex items-center justify-between">
                    <span className="text-xs text-slate-400">{t("gameSetup.config.startingLife")}</span>
                    <IntegerField
                      value={formatConfig.starting_life}
                      min={1}
                      onCommit={(starting_life) =>
                        setFormatConfig({ ...formatConfig, starting_life })
                      }
                      className="w-16 rounded-lg border border-gray-700 bg-gray-800/60 px-2 py-1 text-right text-sm text-white"
                    />
                  </label>

                  {formatConfig.commander_damage_threshold != null && (
                    <label className="flex items-center justify-between">
                      <span className="text-xs text-slate-400">{t("gameSetup.config.commanderDamage")}</span>
                      <IntegerField
                        value={formatConfig.commander_damage_threshold}
                        min={1}
                        onCommit={(commander_damage_threshold) =>
                          setFormatConfig({ ...formatConfig, commander_damage_threshold })
                        }
                        className="w-16 rounded-lg border border-gray-700 bg-gray-800/60 px-2 py-1 text-right text-sm text-white"
                      />
                    </label>
                  )}

                  {formatConfig.poison_counter_threshold != null && (
                    <label className="flex items-center justify-between">
                      <span className="text-xs text-slate-400">{t("gameSetup.config.poisonCounters")}</span>
                      <IntegerField
                        value={formatConfig.poison_counter_threshold}
                        min={1}
                        max={U8_MAX}
                        onCommit={(poison_counter_threshold) =>
                          setFormatConfig({ ...formatConfig, poison_counter_threshold })
                        }
                        className="w-16 rounded-lg border border-gray-700 bg-gray-800/60 px-2 py-1 text-right text-sm text-white"
                      />
                    </label>
                  )}

                  {!formatConfig.team_based && formatConfig.max_players > 2 && (
                    <label className="flex flex-col gap-1">
                      <div className="flex items-center justify-between">
                        <span className="text-xs text-slate-400">{t("gameSetup.config.players")}</span>
                        <span className="text-sm font-medium text-white">{playerCount}</span>
                      </div>
                      <input
                        type="range"
                        min={
                          formatConfig.format === "Horde"
                            ? Math.max(
                                formatConfig.min_players,
                                hordeMinimumPlayers(hordeChallengeDeck),
                              )
                            : formatConfig.min_players
                        }
                        max={formatConfig.max_players}
                        value={playerCount}
                        onChange={(e) => {
                          const next = Number(e.target.value);
                          setPlayerCount(next);
                          setLastPlayerCount(next);
                          if (next !== 2) {
                            setMatchType("Bo1");
                            setLastMatchType("Bo1");
                          }
                        }}
                        className="w-full"
                      />
                    </label>
                  )}

                  {isArchenemyFamilyFormat(formatConfig.format) && (
                    <div className="flex flex-col gap-1">
                      <span className="text-xs text-slate-400">{t("gameSetup.config.archenemySeat")}</span>
                      <div className="flex flex-wrap gap-1 rounded-[10px] border border-gray-700 bg-gray-950/70 p-1">
                        {Array.from({ length: playerCount }, (_, seat) => (
                          <button
                            key={seat}
                            type="button"
                            onClick={() => setFormatConfig({ ...formatConfig, archenemy_player: seat })}
                            className={`min-w-0 flex-1 whitespace-nowrap rounded-[7px] px-3 py-1.5 text-xs font-medium transition-colors ${
                              (formatConfig.archenemy_player ?? 0) === seat
                                ? "bg-indigo-600 text-white"
                                : "bg-gray-800 text-gray-400 hover:bg-gray-700 hover:text-gray-200"
                            }`}
                          >
                            {seat === 0
                              ? t("gameSetup.config.archenemyYou")
                              : t("gameSetup.config.archenemyOpponent", { number: seat })}
                          </button>
                        ))}
                      </div>
                    </div>
                  )}

                  <div className="grid grid-cols-2 gap-1 rounded-[10px] border border-gray-700 bg-gray-950/70 p-1">
                    <button
                      type="button"
                      onClick={() => { setMatchType("Bo1"); setLastMatchType("Bo1"); }}
                      className={`rounded-[7px] px-3 py-1.5 text-xs font-medium transition-colors ${
                        effectiveMatchType === "Bo1"
                          ? "bg-indigo-600 text-white"
                          : "bg-gray-800 text-gray-400 hover:bg-gray-700 hover:text-gray-200"
                      }`}
                    >
                      BO1
                    </button>
                    <button
                      type="button"
                      onClick={() => { setMatchType("Bo3"); setLastMatchType("Bo3"); }}
                      disabled={bo3Disabled}
                      className={`rounded-[7px] px-3 py-1.5 text-xs font-medium transition-colors ${
                        effectiveMatchType === "Bo3"
                          ? "bg-indigo-600 text-white"
                          : "bg-gray-800 text-gray-400 hover:bg-gray-700 hover:text-gray-200"
                      } ${bo3Disabled ? "cursor-not-allowed opacity-40" : ""}`}
                    >
                      BO3
                    </button>
                  </div>

                  {/* CR 733.2a: combo (infinite-loop) detector opt-in, immutable once
                      the game starts. Offered at every player count (Commander infinites). */}
                  <label className="flex flex-col gap-1">
                    <span className="text-xs text-slate-400" title={t("common:comboDetector.title")}>
                      {t("common:comboDetector.label")}
                    </span>
                    <div className="grid grid-cols-3 gap-1 rounded-[10px] border border-gray-700 bg-gray-950/70 p-1">
                      <button
                        type="button"
                        onClick={() => setLoopDetection({ type: "Off" })}
                        className={`rounded-[7px] px-3 py-1.5 text-xs font-medium transition-colors ${
                          loopDetection.type === "Off"
                            ? "bg-indigo-600 text-white"
                            : "bg-gray-800 text-gray-400 hover:bg-gray-700 hover:text-gray-200"
                        }`}
                      >
                        {t("common:comboDetector.off")}
                      </button>
                      <button
                        type="button"
                        title={t("common:comboDetector.interactiveTitle")}
                        onClick={() => setLoopDetection({ type: "Interactive" })}
                        className={`rounded-[7px] px-3 py-1.5 text-xs font-medium transition-colors ${
                          loopDetection.type === "Interactive"
                            ? "bg-indigo-600 text-white"
                            : "bg-gray-800 text-gray-400 hover:bg-gray-700 hover:text-gray-200"
                        }`}
                      >
                        {t("common:comboDetector.interactive")}
                      </button>
                      <button
                        type="button"
                        title={t("common:comboDetector.tournamentTitle")}
                        onClick={() => setLoopDetection({ type: "Tournament" })}
                        className={`rounded-[7px] px-3 py-1.5 text-xs font-medium transition-colors ${
                          loopDetection.type === "Tournament"
                            ? "bg-indigo-600 text-white"
                            : "bg-gray-800 text-gray-400 hover:bg-gray-700 hover:text-gray-200"
                        }`}
                      >
                        {t("common:comboDetector.tournament")}
                      </button>
                    </div>
                  </label>

                  <label className="flex flex-col gap-1">
                    <span className="text-xs text-slate-400">{t("gameSetup.config.whoGoesFirst")}</span>
                    <div className="grid grid-cols-3 gap-1 rounded-[10px] border border-gray-700 bg-gray-950/70 p-1">
                      {(["random", "play", "draw"] as const).map((opt) => (
                        <button
                          key={opt}
                          type="button"
                          onClick={() => setFirstPlayer(opt)}
                          className={`rounded-[7px] px-3 py-1.5 text-xs font-medium capitalize transition-colors ${
                            firstPlayer === opt
                              ? "bg-indigo-600 text-white"
                              : "bg-gray-800 text-gray-400 hover:bg-gray-700 hover:text-gray-200"
                          }`}
                        >
                          {t(`gameSetup.config.firstPlayer.${opt}`)}
                        </button>
                      ))}
                    </div>
                  </label>

                  {formatConfig.commander_damage_threshold != null && (
                    <div className="rounded-lg border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-xs text-amber-200">
                      {t("gameSetup.commanderNote", {
                        threshold: formatConfig.commander_damage_threshold,
                      })}
                    </div>
                  )}
                </div>
              )}

              {/* Separator */}
              <div className="border-t border-white/8" />

              {/* Horde: pick the self-piloting deck the survivors face. The AI
                  seat's library is engine-supplied, so this replaces the usual
                  AI deck selection for this format. */}
              {selectedFormat === "Horde" && (
                <>
                  <HordeDeckSelector
                    value={hordeChallengeDeck}
                    onChange={handleHordeDeckChange}
                  />
                  <div className="border-t border-white/8" />
                </>
              )}
              <PileSourceChoice
                format={selectedFormat}
                value={pile.source}
                onChange={setPile}
              />

              {/* AI opponent configuration */}
              <AiOpponentConfig
                selectedFormat={formatConfig?.format}
                selectedMatchType={effectiveMatchType}
                opponentCount={Math.max(1, playerCount - 1)}
                onCandidateCountChange={setLegalAiDeckCount}
                catalog={aiCatalog}
              />

              {noLegalAiDecks && (
                <div className="rounded-lg border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-xs text-amber-200">
                  {formatConfig?.format
                    ? t("gameSetup.noLegalAiDecks.withFormat", { format: formatConfig.format })
                    : t("gameSetup.noLegalAiDecks.generic")}
                </div>
              )}

              {!formatSupportsAi && (
                <div className="rounded-lg border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-xs text-amber-200">
                  {t("gameSetup.aiUnsupportedFormat", { format: selectedFormat })}
                </div>
              )}

            </MenuPanel>
          </div>
        </div>
      </MenuShell>

      <ModalPanelShell
        open={formatPickerOpen}
        eyebrow={t("gameSetup.eyebrow")}
        title={t("gameSetup.formatPicker.title")}
        subtitle={t("gameSetup.formatPicker.subtitle")}
        onClose={() => setFormatPickerOpen(false)}
        returnFocusRef={formatPickerTriggerRef}
        maxWidthClassName="max-w-3xl"
        bodyClassName="overflow-y-auto px-4 pt-4 lg:px-6 lg:pt-6"
      >
        <div className="pb-4 lg:pb-6">
          <FormatPicker
            formats={SETUP_FORMATS}
            onFormatSelect={(format) => {
              applyFormat(format);
              setFormatPickerOpen(false);
            }}
            onDuelDecksSelect={() => {
              setFormatPickerOpen(false);
              setDuelDecksOpen(true);
            }}
          />
        </div>
      </ModalPanelShell>

      <DuelDeckPicker
        open={duelDecksOpen}
        eyebrow={t("gameSetup.eyebrow")}
        onClose={closeDuelDecks}
        onPick={(chosen, opposing, shownCopy) => void handleDuelDeckPick(chosen, opposing, shownCopy)}
        returnFocusRef={formatPickerTriggerRef}
      />
    </div>
  );
}
