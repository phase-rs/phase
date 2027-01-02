import type { ReactNode } from "react";
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import type { GameFormat, MatchType } from "../../adapter/types";
import type { FeedDeck } from "../../types/feed";
import {
  ACTIVE_DECK_KEY,
  DECKS_CHANGED_EVENT,
  RANDOM_DECK_SELECTION,
  listSavedDeckNames,
  getDeckMeta,
  captureSavedDeck,
  deleteDeck,
  MAX_FOLDER_NAME_LENGTH,
  type DeckFolder,
} from "../../constants/storage";
import { withSavedDeckLibrary } from "../../services/savedDeckTransaction";
import { attemptSavedDeckWrite } from "../../services/savedDeckWriteFailure";
import { PROFILE_REPLACED_EVENT } from "../../stores/cloudSyncStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useEffectiveOffline } from "../../stores/connectivityStore";
import { useDeckFolders } from "../../hooks/useDeckFolders";
import { DeckActionsMenu } from "./DeckActionsMenu";
import { FolderActionsMenu } from "./FolderActionsMenu";
import { DeckSection } from "./DeckSection";
import { DECK_CONSTRUCTION_FORMATS } from "../../data/formatRegistry";
import {
  getDeckFeedOrigin,
  listSubscriptions,
  refreshAllFeeds,
  adoptFeedDeck,
} from "../../services/feedService";
import {
  useCachedFeed,
  useFeedCacheSnapshot,
} from "../../services/feedPersistence";
import { FeedManagerModal } from "./FeedManagerModal";
import { FeedAttribution } from "./FeedAttribution";
import { FEED_REGISTRY } from "../../data/feedRegistry";
import { ConfirmDialog } from "../ui/ConfirmDialog";
import { ManaSymbol } from "../mana/ManaSymbol";
import { useCardImage } from "../../hooks/useCardImage";
import { useDeckEntryPrinting } from "../deck-builder/deckGrouping";
import { commanderNames, isCommanderEntryArray, representativeDeckVisual, type DeckVisualIdentity } from "../../services/deckParser";
import {
  describeUnsupportedGaps,
  evaluateDeckCompatibilityBatch,
  type DeckCompatibilityResult,
} from "../../services/deckCompatibility";
import {
  buildDeckCatalog,
  savedDeckCatalogId,
  type DeckCatalogCandidate,
} from "../../services/deckCatalog";
import type { AiDeckCatalogResult } from "../../services/aiDeckCatalog";
import {
  pickRandomDeckCandidate,
  randomDeckPriority,
  type RandomDeckCandidate,
} from "../../services/randomDeckSelection";
import {
  applyPoolSelection,
  isPoolSelectionEmpty,
  summarizePoolSelection,
  withCatalogSavedNames,
  type PoolCandidate,
} from "../../services/randomPoolSelection";
import { usePoolFolderIndex } from "../../hooks/usePoolFolderIndex";
import {
  candidateMatchesBracketConstraint,
  resolveBracketDrawBase,
  resolveRandomDrawPool,
  type AiRandomPoolOptions,
  type BracketTaggedCandidate,
} from "../../services/aiRandomPool";
import { RandomPoolTree } from "./RandomPoolTree";
import { ImportDeckModal, type ImportDeckLaunchRequest } from "./ImportDeckModal";
import { PreconDeckModal } from "./PreconDeckModal";
import type { ImportSession } from "./importSession";
import { isDuelDeck } from "../../services/duelDecks";
import { PRECON_DECK_PREFIX, savePreconDeck } from "../../services/preconDecks";
import type { DeckEntry as PreconDeckEntry } from "../../hooks/useDecks";
import { MenuPanel } from "./MenuShell";
import { menuButtonClass } from "./buttonStyles";
import { useSetSymbol } from "../../hooks/useSetSymbols";
import {
  getDeckCardCount,
  getDeckColorIdentity,
  getDeckColorIdentityPips,
  getRepresentativeDeckVisual,
  isBundledDeck,
} from "./deckHelpers";
import { BASIC_LAND_NAMES } from "../../constants/game";
import { BracketEstimateChip, ManualBracketChip } from "../deck-builder/BracketEstimateChip";
import { MenuSelect } from "../ui/MenuSelect";
import { TextPromptDialog } from "../ui/TextPromptDialog";
import { useBracketEstimate } from "../../hooks/useBracketEstimate";
import { isCommanderFamilyFormat, type CommanderBracket } from "../../types/bracket";

const PRECON_PAGE_SIZE = 12;
/** Sentinel section ids for the virtual/system folders in the collapse set. */
const STARRED_SECTION_ID = "__starred__";
const UNFILED_SECTION_ID = "__unfiled__";
const STARTER_SECTION_ID = "__starter__";
const PRECON_SECTION_ID = "__precon__";
const DECK_GRID_CLASS = "grid w-full gap-4 grid-cols-[repeat(auto-fill,minmax(15rem,1fr))]";
const DECK_SCAN_BATCH_SIZE = 1;
const COVERAGE_SCAN_BATCH_SIZE = 6;

type SelectableRandomDeckCandidate = RandomDeckCandidate & {
  deckName: string;
  /** Resolved bracket tier (static tag or engine estimate) for the AI-matching
   *  bracket restriction; null when unknown or outside single-player setup. */
  bracket: CommanderBracket | null;
};

type FolderPromptRequest =
  | { kind: "create" }
  | { kind: "create-and-assign"; deckName: string }
  | { kind: "rename"; folderId: string; currentName: string };

/** Tags that represent a format/archetype — shown with active (green) styling. */
const FORMAT_TAGS = new Set([
  ...DECK_CONSTRUCTION_FORMATS.flatMap((m) => [
    m.format.toLowerCase(),
    m.label.toLowerCase(),
    m.short_label.toLowerCase(),
  ]),
  "metagame",
]);
const DECK_FORMATS = DECK_CONSTRUCTION_FORMATS;
const BASIC_LAND_COLORS: Record<string, string> = {
  Plains: "W",
  Island: "U",
  Swamp: "B",
  Mountain: "R",
  Forest: "G",
  "Snow-Covered Plains": "W",
  "Snow-Covered Island": "U",
  "Snow-Covered Swamp": "B",
  "Snow-Covered Mountain": "R",
  "Snow-Covered Forest": "G",
};
const COLOR_ORDER = ["W", "U", "B", "R", "G"];

type DeckFilter = "all" | GameFormat;
type DeckSort = "alpha" | "recent" | "format";
type SelectDeckSourceFilter = "all" | "user" | "feed" | "precon";

function coverageFromPct(coveragePct: number | null | undefined): DeckCompatibilityResult["coverage"] {
  if (coveragePct == null) return null;
  return {
    total_unique: 100,
    supported_unique: Math.max(0, Math.min(100, Math.round(coveragePct))),
    unsupported_cards: [],
  };
}

function getPreconColorIdentity(deck: PreconDeckEntry | undefined): string[] {
  if (!deck) return [];
  const colors = new Set<string>();
  for (const entry of deck.mainBoard) {
    const color = BASIC_LAND_COLORS[entry.name];
    if (color) colors.add(color);
  }
  return COLOR_ORDER.filter((color) => colors.has(color));
}

function preconCandidateToDeckEntry(candidate: DeckCatalogCandidate): PreconDeckEntry {
  if (candidate.source.type !== "precon") {
    throw new Error("Expected precon deck candidate");
  }
  return {
    code: candidate.source.code,
    name: candidate.name.replace(/\s+\([^()]+\)$/, ""),
    type: candidate.preconDeck?.type ?? "Commander Deck",
    coveragePct: candidate.coveragePct ?? 100,
    mainBoard: candidate.deck.main.map((entry) => ({ name: entry.name, count: entry.count })),
    sideBoard: candidate.deck.sideboard.map((entry) => ({ name: entry.name, count: entry.count })),
    commander: candidate.deck.commander && commanderNames(candidate.deck.commander).map((name) => ({ name, count: 1 })),
  };
}

/** Ordered list of format filters shown in the filter bar. */
const FORMAT_FILTERS: Array<{ key: DeckFilter; label: string; aetherhubUrl?: string }> = [
  { key: "all", label: "All" },
  ...DECK_FORMATS.map((m) => ({
    key: m.format,
    label: m.label,
    aetherhubUrl:
      m.format === "Historic"
        ? "https://aetherhub.com/Metagame/Historic"
        : m.format === "Brawl"
          ? "https://aetherhub.com/Metagame/Brawl"
          : undefined,
  })),
];

const PRECON_SET_ALL = "__all__";

function savedPreconSetCode(deckName: string): string | null {
  if (!deckName.startsWith(PRECON_DECK_PREFIX)) return null;
  return deckName.slice(PRECON_DECK_PREFIX.length).match(/\(([^()]+)\)$/)?.[1] ?? null;
}

function savedPreconMatchesSetFilter(deckName: string, setFilter: string): boolean {
  const code = savedPreconSetCode(deckName);
  return code != null && (setFilter === PRECON_SET_ALL || code === setFilter);
}

function DeckArtTile({ visual }: { visual: DeckVisualIdentity | null }) {
  const name = visual?.name ?? "";
  const { scryfallId } = useDeckEntryPrinting({ name, count: 1, sourcePrinting: visual?.sourcePrinting });
  const { src, isLoading, advanceFailedSource } = useCardImage(name, {
    size: "art_crop",
    scryfallId,
    sourcePrinting: visual?.sourcePrinting,
  });

  if (!visual || isLoading || !src) {
    return <div className="absolute inset-0 animate-pulse bg-gray-800" />;
  }

  return (
    <img
      src={src}
      alt=""
      className="absolute inset-0 h-full w-full object-cover"
      onError={() => advanceFailedSource?.(src)}
    />
  );
}

export function StatusBadge({ label, active }: { label: string; active: boolean }) {
  return (
    <span
      className={`rounded px-1.5 py-0.5 text-[10px] font-semibold uppercase tracking-wider ${
        active ? "bg-emerald-500/80 text-black" : "bg-gray-700/80 text-gray-200"
      }`}
    >
      {label}
    </span>
  );
}

function EstimatedBracketChipForDeck({ candidate }: { candidate: DeckCatalogCandidate }) {
  const { estimate } = useBracketEstimate({
    deck: candidate.deck,
    commanders: commanderNames(candidate.deck.commander),
    format: candidate.knownFormat,
    declaredTier: null,
    comboDeclaration: candidate.comboDeclaration,
  });
  return <BracketEstimateChip tier={estimate?.tier ?? null} />;
}

/** Bracket tags apply only to Commander-family formats. A manual declaration
 * takes precedence without scheduling an estimate for that deck. */
function BracketChipForDeck({ candidate }: { candidate: DeckCatalogCandidate }) {
  if (!isCommanderFamilyFormat(candidate.knownFormat)) return null;
  if (candidate.bracket != null) {
    return <ManualBracketChip bracket={candidate.bracket} />;
  }
  return <EstimatedBracketChipForDeck candidate={candidate} />;
}

interface DeckTileProps {
  deckName: string;
  isActive: boolean;
  compatibility: DeckCompatibilityResult | undefined;
  onClick: () => void;
  onEdit?: () => void;
  onDelete?: () => void;
  onAdopt?: () => void;
  /** When true, suppress the feed badge (used in subscription view where the header already identifies the feed). */
  hideFeedBadge?: boolean;
  /** Provide feed deck data directly so the tile doesn't depend on localStorage. */
  feedDeckOverride?: FeedDeck;
  /** Provide precon data directly for virtual precon tiles not yet saved locally. */
  preconDeckOverride?: PreconDeckEntry;
  /** Catalog candidate — when provided and the deck is Commander format, renders
   *  a BracketEstimateChip in the tile's footer. */
  catalogCandidate?: DeckCatalogCandidate;
  /** Organize control (star + move-to-folder kebab) rendered next to Edit. */
  actionsMenu?: ReactNode;
}

const DeckTile = memo(function DeckTile({ deckName, isActive, compatibility, onClick, onEdit, onDelete, onAdopt, hideFeedBadge, feedDeckOverride, preconDeckOverride, catalogCandidate, actionsMenu }: DeckTileProps) {
  const { t } = useTranslation(["menu", "common"]);
  const [coverageHovered, setCoverageHovered] = useState(false);
  const [confirmingDelete, setConfirmingDelete] = useState(false);

  useEffect(() => {
    if (!confirmingDelete) return;
    const timer = setTimeout(() => setConfirmingDelete(false), 3000);
    return () => clearTimeout(timer);
  }, [confirmingDelete]);
  const colors = compatibility?.color_identity
    ?? feedDeckOverride?.colors
    ?? (preconDeckOverride
      ? isDuelDeck(preconDeckOverride) ? null : getPreconColorIdentity(preconDeckOverride)
      : getDeckColorIdentity(deckName));
  const colorPips = getDeckColorIdentityPips(colors);
  const count = feedDeckOverride
    ? feedDeckOverride.main.reduce((sum, e) => sum + e.count, 0)
    : preconDeckOverride
      ? preconDeckOverride.mainBoard.reduce((sum, e) => sum + e.count, 0)
    : getDeckCardCount(deckName);
  const preconName = preconDeckOverride?.commander?.[0]?.name
    ?? preconDeckOverride?.mainBoard.find((entry) => !BASIC_LAND_NAMES.has(entry.name))?.name;
  const representativeVisual: DeckVisualIdentity | null = preconDeckOverride
    ? preconName
      ? { name: preconName }
      : null
    : feedDeckOverride
      ? representativeDeckVisual({
          ...feedDeckOverride,
          commander: isCommanderEntryArray(feedDeckOverride.commander) ? feedDeckOverride.commander : undefined,
        })
      : getRepresentativeDeckVisual(deckName);
  const feedOrigin = getDeckFeedOrigin(deckName);
  const feedForBadge = useCachedFeed(feedOrigin ?? "");
  const feedBadge = !hideFeedBadge && feedOrigin ? (feedForBadge?.name ?? t("deckTile.feedBadge")) : null;
  const isPrecon = deckName.startsWith(PRECON_DECK_PREFIX);
  const displayName = isPrecon ? deckName.slice(PRECON_DECK_PREFIX.length) : deckName;
  const coverage = compatibility?.coverage ?? coverageFromPct(preconDeckOverride?.coveragePct);

  return (
    <div
      role="button"
      tabIndex={0}
      onClick={onClick}
      onKeyDown={(e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); onClick(); } }}
      className={`group relative flex cursor-pointer flex-col overflow-hidden rounded-xl bg-black/20 text-left transition hover:-translate-y-0.5 ${
        isActive
          ? "ring-2 ring-emerald-400/55"
          : "ring-1 ring-white/10 hover:ring-white/25"
      }`}
    >
      {/* Inset card-frame hairline — the mockup's "card" look. */}
      <span className="pointer-events-none absolute inset-1 z-30 rounded-[10px] ring-1 ring-white/[0.06]" />

      {/* Art header: real Scryfall card art + color identity + source/state badges. */}
      <div className="relative h-28 overflow-hidden">
        <DeckArtTile visual={representativeVisual} />
        <div className="absolute inset-0 bg-gradient-to-t from-black/85 via-black/15 to-transparent" />

        {/* Color identity as actual Scryfall mana symbols, clustered top-right.
            A dark backing chip keeps the bright pips legible over any card art —
            without it the gold/white symbols wash out against light artwork. */}
        {colorPips && (
          <div className="absolute right-2 top-2 z-10 flex items-center gap-0.5 rounded-full bg-black/75 px-2 py-1 shadow-[0_2px_8px_rgba(0,0,0,0.6)] ring-1 ring-white/20 backdrop-blur-sm">
            {colorPips.map((color) => (
              <ManaSymbol key={color} shard={color} size="xs" />
            ))}
          </div>
        )}

        {/* Top-left: selected check only — the source label lives in the body so
            it never competes with the color-identity mana pips. Hover actions
            (delete/adopt) overlay this corner. */}
        {isActive && (
          <span className="absolute left-2 top-2 z-10 flex h-5 w-5 items-center justify-center rounded-full bg-emerald-400 text-[#04241a]">
            <svg viewBox="0 0 16 16" fill="currentColor" className="h-3 w-3"><path d="M13.78 4.22a.75.75 0 0 1 0 1.06l-6.5 6.5a.75.75 0 0 1-1.06 0l-3-3a.75.75 0 1 1 1.06-1.06L6.75 10.19l5.97-5.97a.75.75 0 0 1 1.06 0Z" /></svg>
          </span>
        )}

        {onDelete && (
          confirmingDelete ? (
            <div className="absolute left-2 top-2 z-20 flex gap-1">
              <button
                onClick={(e) => { e.stopPropagation(); onDelete(); setConfirmingDelete(false); }}
                className="rounded-full bg-red-600 px-2 py-0.5 text-[10px] font-semibold text-white transition-colors hover:bg-red-500"
              >
                {t("deckTile.delete")}
              </button>
              <button
                onClick={(e) => { e.stopPropagation(); setConfirmingDelete(false); }}
                className="rounded-full bg-black/70 px-2 py-0.5 text-[10px] font-medium text-gray-300 transition-colors hover:bg-black/90"
              >
                {t("common:actions.cancel")}
              </button>
            </div>
          ) : (
            <button
              onClick={(e) => { e.stopPropagation(); setConfirmingDelete(true); }}
              className="absolute left-2 top-2 z-20 flex h-6 w-6 items-center justify-center rounded-full bg-black/70 text-gray-400 opacity-0 transition-opacity hover:bg-red-600 hover:text-white group-hover:opacity-100"
              title={t("deckTile.deleteTitle")}
            >
              <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="currentColor" className="h-3.5 w-3.5">
                <path fillRule="evenodd" d="M5 3.25V4H2.75a.75.75 0 0 0 0 1.5h.3l.815 8.15A1.5 1.5 0 0 0 5.357 15h5.285a1.5 1.5 0 0 0 1.493-1.35l.815-8.15h.3a.75.75 0 0 0 0-1.5H11v-.75A2.25 2.25 0 0 0 8.75 1h-1.5A2.25 2.25 0 0 0 5 3.25Zm2.25-.75a.75.75 0 0 0-.75.75V4h3v-.75a.75.75 0 0 0-.75-.75h-1.5ZM6.05 6a.75.75 0 0 1 .787.713l.275 5.5a.75.75 0 0 1-1.498.075l-.275-5.5A.75.75 0 0 1 6.05 6Zm3.9 0a.75.75 0 0 1 .712.787l-.275 5.5a.75.75 0 0 1-1.498-.075l.275-5.5A.75.75 0 0 1 9.95 6Z" clipRule="evenodd" />
              </svg>
            </button>
          )
        )}

        {onAdopt && (
          <button
            onClick={(e) => { e.stopPropagation(); onAdopt(); }}
            className="absolute left-2 top-2 z-20 rounded bg-black/70 px-2 py-1 text-[10px] font-medium text-white opacity-0 transition-opacity hover:bg-black/90 group-hover:opacity-100"
            title={t("deckTile.copyTitle")}
          >
            {t("deckTile.copy")}
          </button>
        )}
      </div>

      {/* Solid body: name + edit, then count + legality/coverage badges. */}
      <div className="relative bg-black/25 px-3 py-2.5">
        {preconDeckOverride?.code && (
          <div className="mb-1.5">
            <PreconSetBadge deck={preconDeckOverride} />
          </div>
        )}
        <div className="flex items-center gap-2">
          <p className="line-clamp-3 min-w-0 flex-1 break-words font-display text-[0.95rem] font-semibold tracking-[-0.01em] text-white">{displayName}</p>
          {onEdit && (
            <button
              onClick={(e) => { e.stopPropagation(); onEdit(); }}
              className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full bg-black/35 text-gray-400 transition-colors hover:bg-indigo-600 hover:text-white"
              title={t("deckTile.edit", { name: displayName })}
              aria-label={t("deckTile.edit", { name: displayName })}
            >
              <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="currentColor" className="h-3.5 w-3.5">
                <path d="M11.013 1.427a1.75 1.75 0 0 1 2.474 2.474L6.226 11.16a2.25 2.25 0 0 1-.892.547l-2.115.705a.5.5 0 0 1-.632-.632l.705-2.115a2.25 2.25 0 0 1 .547-.892l7.174-7.346Z" />
                <path d="M3.75 13.5a.75.75 0 0 0 0 1.5h8.5a.75.75 0 0 0 0-1.5h-8.5Z" />
              </svg>
            </button>
          )}
          {actionsMenu}
        </div>
        <div className="mt-1.5 flex flex-wrap items-center gap-1.5">
          <span className="font-display text-xs text-slate-400 tabular-nums">{t("deckTile.cardCount", { count })}</span>
          {feedBadge && (
            <span
              className="max-w-[9rem] truncate rounded bg-white/[0.06] px-1.5 py-0.5 text-[9px] font-medium uppercase tracking-wide text-slate-400"
              title={feedBadge}
            >
              {feedBadge}
            </span>
          )}
          <div className="ml-auto flex flex-wrap items-center justify-end gap-1">
            {/* Bracket estimate chip (Commander decks only) */}
            {catalogCandidate && <BracketChipForDeck candidate={catalogCandidate} />}
            {/* Feed format/archetype tags */}
            {feedDeckOverride?.tags?.map((tag) => (
              <StatusBadge key={tag} label={tag} active={FORMAT_TAGS.has(tag)} />
            ))}
            {isPrecon && !preconDeckOverride && !feedDeckOverride?.tags?.length && (
              <StatusBadge label={t("deckTile.preconBadge")} active />
            )}
            {/* Engine compatibility badges */}
            {compatibility?.standard.compatible && <StatusBadge label="STD" active />}
            {!preconDeckOverride && compatibility?.commander.compatible && <StatusBadge label="CMD" active />}
            {compatibility?.bo3_ready && <StatusBadge label="BO3" active />}
            {compatibility && compatibility.unknown_cards.length > 0 && (
              <span
                className="rounded bg-amber-500/80 px-1.5 py-0.5 text-[10px] font-semibold uppercase tracking-wider text-black"
                title={t("deckTile.unknownCardsTitle", { cards: compatibility.unknown_cards.join("\n") })}
              >
                {t("deckTile.unknown", { count: compatibility.unknown_cards.length })}
              </span>
            )}
          </div>
          {coverage && coverage.supported_unique < coverage.total_unique && (() => {
            const { supported_unique, total_unique, unsupported_cards } = coverage;
            const pct = total_unique > 0 ? (supported_unique / total_unique) * 100 : 0;
            const barColor =
              pct >= 75 ? "bg-lime-500"
              : pct >= 50 ? "bg-amber-500"
              : "bg-red-500";
            const totalCopiesAffected = unsupported_cards.reduce((sum, c) => sum + (c.copies ?? 1), 0);
            return (
              <div
                className="flex w-full items-center gap-1.5"
                title={t("deckTile.unsupportedTitle", {
                  unique: unsupported_cards.length,
                  copies: totalCopiesAffected,
                  cards: unsupported_cards.map((c) => `${(c.copies ?? 1) > 1 ? `${c.copies}x ` : ""}${c.name}: ${describeUnsupportedGaps(c)}`).join("\n"),
                })}
                onMouseEnter={() => setCoverageHovered(true)}
                onMouseLeave={() => setCoverageHovered(false)}
              >
                <div className="h-1 flex-1 overflow-hidden rounded-full bg-white/10">
                  <div
                    className={`h-full rounded-full ${barColor}`}
                    style={{ width: `${pct}%` }}
                  />
                </div>
                <span className="shrink-0 text-right text-[10px] tabular-nums text-gray-400" style={{ minWidth: `${String(total_unique).length * 2 + 1}ch` }}>
                  {coverageHovered ? `${Math.round(pct)}%` : `${supported_unique}/${total_unique}`}
                </span>
              </div>
            );
          })()}
        </div>
      </div>
    </div>
  );
});

interface SavedDeckTileProps {
  deckName: string;
  isActive: boolean;
  compatibility: DeckCompatibilityResult | undefined;
  onTileClick: (deckName: string) => void;
  onEditDeck?: (deckName: string) => void;
  onDeleteDeck: (deckName: string) => void;
  preconCandidate?: DeckCatalogCandidate;
  /** Non-precon catalog candidate — provides deck + format data for bracket chip. */
  catalogCandidate?: DeckCatalogCandidate;
  /**
   * Organize props — passed flat (not wrapped in an object) so each one keeps a
   * stable identity across re-renders and `SavedDeckTile`'s memo holds during
   * coverage-scan storms. The star + move-to-folder kebab renders only when the
   * organize callbacks are present (manage mode, user decks); `folders` and the
   * callbacks are stable refs from the parent, `starred`/`currentFolderId` are
   * primitives read from the deck's metadata.
   */
  folders?: DeckFolder[];
  starred?: boolean;
  currentFolderId?: string;
  onToggleStar?: (deckName: string) => void;
  onAssignFolder?: (deckName: string, folderId: string | null) => void;
  onNewFolder?: (deckName: string) => void;
}

const SavedDeckTile = memo(function SavedDeckTile({
  deckName,
  isActive,
  compatibility,
  onTileClick,
  onEditDeck,
  onDeleteDeck,
  preconCandidate,
  catalogCandidate,
  folders,
  starred,
  currentFolderId,
  onToggleStar,
  onAssignFolder,
  onNewFolder,
}: SavedDeckTileProps) {
  const handleClick = useCallback(() => onTileClick(deckName), [deckName, onTileClick]);
  const handleEdit = useMemo(
    () => onEditDeck ? () => onEditDeck(deckName) : undefined,
    [deckName, onEditDeck],
  );
  const handleDelete = useCallback(() => onDeleteDeck(deckName), [deckName, onDeleteDeck]);
  const preconDeckOverride = useMemo(
    () => preconCandidate ? preconCandidateToDeckEntry(preconCandidate) : undefined,
    [preconCandidate],
  );

  // The four narrow together, so TS proves the callbacks defined inside — no
  // non-null assertions needed. Present only in manage mode for user decks.
  const actionsMenu =
    folders && onToggleStar && onAssignFolder && onNewFolder ? (
      <DeckActionsMenu
        starred={!!starred}
        folders={folders}
        currentFolderId={currentFolderId}
        onToggleStar={() => onToggleStar(deckName)}
        onAssignFolder={(folderId) => onAssignFolder(deckName, folderId)}
        onNewFolder={() => onNewFolder(deckName)}
      />
    ) : undefined;

  return (
    <DeckTile
      deckName={deckName}
      isActive={isActive}
      compatibility={compatibility}
      preconDeckOverride={preconDeckOverride}
      catalogCandidate={catalogCandidate ?? preconCandidate}
      onClick={handleClick}
      onEdit={handleEdit}
      onDelete={handleDelete}
      actionsMenu={actionsMenu}
    />
  );
});

interface FeedDeckTileProps {
  deck: FeedDeck;
  isActive: boolean;
  compatibility: DeckCompatibilityResult | undefined;
  onTileClick: (deckName: string) => void;
  onAdopt: (deckName: string) => void;
}

const FeedDeckTile = memo(function FeedDeckTile({
  deck,
  isActive,
  compatibility,
  onTileClick,
  onAdopt,
}: FeedDeckTileProps) {
  const handleClick = useCallback(() => onTileClick(deck.name), [deck.name, onTileClick]);
  const handleAdopt = useCallback(() => onAdopt(deck.name), [deck.name, onAdopt]);

  return (
    <DeckTile
      deckName={deck.name}
      isActive={isActive}
      compatibility={compatibility}
      onClick={handleClick}
      onAdopt={handleAdopt}
      hideFeedBadge
      feedDeckOverride={deck}
    />
  );
});

function PreconSetBadge({ deck }: { deck: PreconDeckEntry | undefined }) {
  const { t } = useTranslation("menu");
  const { src: setIcon, isLoading, advanceFailedSource } = useSetSymbol(deck?.code);
  if (!deck?.code) return null;

  return (
    <span
      className="flex h-7 min-w-7 items-center justify-center rounded-full bg-black/65 px-1.5 text-[10px] font-bold uppercase tracking-wide text-white/80 ring-1 ring-white/15 backdrop-blur-sm"
      title={deck.code}
    >
      {setIcon ? (
        <img
          src={setIcon}
          alt={t("deckTile.setIconAlt", { code: deck.code })}
          className="h-[18px] w-[18px] invert"
          onError={() => advanceFailedSource(setIcon)}
        />
      ) : !isLoading ? (
        deck.code
      ) : null}
    </span>
  );
}

interface MyDecksProps {
  mode: "manage" | "select";
  selectedFormat?: GameFormat;
  selectedMatchType?: MatchType;
  activeDeckName?: string | null;
  onSelectDeck?: (deckName: string) => void;
  onConfirmSelection?: () => void;
  confirmLabel?: string;
  confirmAction?: ReactNode;
  onCreateDeck?: () => void;
  onEditDeck?: (deckName: string) => void;
  randomSelectionMode?: "resolveImmediately" | "defer";
  /** When true, render without the MenuPanel wrapper and header (for embedding). */
  bare?: boolean;
  /**
   * Called when the compatibility result for the currently-active deck changes.
   * We push only the active deck's compat (not the entire map) so the parent
   * doesn't re-render once per scanned deck — see GameSetupPage which reads
   * only `compatibilities[activeDeckName]`. Passing the whole map turned
   * scanner batch results into a fan-out storm through the parent's render tree.
   */
  onActiveDeckCompatChange?: (compat: DeckCompatibilityResult | null) => void;
  /**
   * Completed catalog snapshot hoisted from the setup page's shared AI
   * catalog analysis. Present only in single-player setup once the analysis
   * lands; the deferred human pool (tree, bracket base, counts, fallback)
   * derives from the legal `candidates` — never the search-narrowed display
   * — so the preview matches what game start can draw, while group toggles
   * clear overrides against the complete raw `allCandidates`. Absent
   * everywhere else (multiplayer select has no AI context, so the pool
   * selection applies alone there).
   */
  aiCatalog?: AiDeckCatalogResult;
  /** An import deep link: mounts a second, prefilled Import dialog while set. Each new `id` remounts it. */
  importLink?: {
    id: number;
    text: string;
    error: string | null;
    launchRequest: ImportDeckLaunchRequest | null;
  } | null;
  onImportLinkClose?: () => void;
}

type MyDecksTab = "decks" | "subscriptions";

export function MyDecks({
  mode,
  selectedFormat,
  selectedMatchType,
  activeDeckName = null,
  onSelectDeck,
  onConfirmSelection,
  confirmLabel = "Continue",
  confirmAction,
  onCreateDeck,
  onEditDeck,
  randomSelectionMode = "resolveImmediately",
  bare = false,
  onActiveDeckCompatChange,
  aiCatalog,
  importLink,
  onImportLinkClose,
}: MyDecksProps) {
  const { t } = useTranslation(["menu", "common"]);
  const effectiveOffline = useEffectiveOffline();
  const [activeTab, setActiveTab] = useState<MyDecksTab>("decks");
  const [deckNames, setDeckNames] = useState<string[]>([]);
  const [showImport, setShowImport] = useState(false);
  const [showPrecon, setShowPrecon] = useState(false);
  const [showFeedManager, setShowFeedManager] = useState(false);
  const [isRefreshing, setIsRefreshing] = useState(false);
  const [compatibilities, setCompatibilities] = useState<Record<string, DeckCompatibilityResult>>({});
  const [isEvaluating, setIsEvaluating] = useState(false);
  const [isPickingRandomDeck, setIsPickingRandomDeck] = useState(false);
  const [compatibilityStatus, setCompatibilityStatus] = useState<string | null>(null);
  const [compatibilityError, setCompatibilityError] = useState<string | null>(null);
  const pendingCompatibility = useRef(new Set<string>());
  const pendingCoverage = useRef(new Set<string>());
  const completedCoverage = useRef(new Set<string>());
  const coverageInFlight = useRef(false);
  const compatibilityGeneration = useRef(0);
  const [deckScanIndex, setDeckScanIndex] = useState(0);
  const [coverageStatus, setCoverageStatus] = useState<{ deckName: string; remaining: number } | null>(null);
  const [coverageQueueVersion, setCoverageQueueVersion] = useState(0);
  const [catalogCandidates, setCatalogCandidates] = useState<DeckCatalogCandidate[]>([]);
  /** Catalog ids of the precons the engine accepts for best of three in `format`. */
  const [bestOfThreePrecons, setBestOfThreePrecons] = useState<{
    format: GameFormat;
    ids: ReadonlySet<string>;
  } | null>(null);
  const [preconDisplayCount, setPreconDisplayCount] = useState(PRECON_PAGE_SIZE);
  const feedCache = useFeedCacheSnapshot();

  const contextualFilter = useMemo<DeckFilter | null>(() => {
    return selectedFormat && DECK_FORMATS.some((m) => m.format === selectedFormat)
      ? selectedFormat
      : null;
  }, [selectedFormat]);
  const [activeFilter, setActiveFilter] = useState<DeckFilter>(contextualFilter ?? "all");
  const [selectSourceFilter, setSelectSourceFilter] = useState<SelectDeckSourceFilter>("all");
  const [preconSetFilter, setPreconSetFilter] = useState(PRECON_SET_ALL);
  const selectedFormatForCompatibility = selectedFormat ?? (activeFilter === "all" ? null : activeFilter);
  const activeFilterOption = FORMAT_FILTERS.find((option) => option.key === activeFilter);
  const formatMenuItems = useMemo(
    () =>
      FORMAT_FILTERS.map(({ key, label }) => ({
        value: key,
        label: key === "all" ? t("myDecks.filterAll") : label,
      })),
    [t],
  );
  const formatMenuLabel =
    activeFilter === "all" ? t("myDecks.filterAll") : (activeFilterOption?.label ?? t("myDecks.filterAll"));
  const selectSourceMenuItems = useMemo(
    () => [
      { value: "all", label: t("myDecks.sourceFilter.all") },
      { value: "user", label: t("myDecks.sourceFilter.user") },
      { value: "feed", label: t("myDecks.sourceFilter.feed") },
      { value: "precon", label: t("myDecks.sourceFilter.precon") },
    ],
    [t],
  );
  const selectSourceMenuLabel =
    selectSourceMenuItems.find((item) => item.value === selectSourceFilter)?.label
    ?? t("myDecks.sourceFilter.all");
  const requiresCompatibilityFilter = activeFilter !== "all";
  const [activeSort, setActiveSort] = useState<DeckSort>(
    mode === "select" ? (selectedFormat ? "format" : "recent") : "alpha",
  );
  const sortMenuItems = useMemo(() => {
    const items = [
      { value: "alpha", label: t("myDecks.sortName") },
      { value: "recent", label: t("myDecks.sortDateAdded") },
    ];
    if (selectedFormat) {
      items.push({ value: "format", label: t("myDecks.sortFormat") });
    }
    return items;
  }, [t, selectedFormat]);
  const sortMenuLabel =
    sortMenuItems.find((item) => item.value === activeSort)?.label ?? t("myDecks.sortName");
  const [sortAsc, setSortAsc] = useState(mode !== "select");
  const [searchQuery, setSearchQuery] = useState("");
  const [folderPrompt, setFolderPrompt] = useState<FolderPromptRequest | null>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);

  // Folder/star organization (user decks only). The grouping authority +
  // mutators come from useDeckFolders; collapse state lives in preferences so
  // it persists and cloud-syncs.
  const { folders, group, createFolder, renameFolder, deleteFolder, assignDeck, toggleStar } =
    useDeckFolders();
  const collapsedFolderIds = usePreferencesStore((s) => s.collapsedFolderIds);
  const toggleFolderCollapsed = usePreferencesStore((s) => s.toggleFolderCollapsed);
  const setCollapsedFolderIds = usePreferencesStore((s) => s.setCollapsedFolderIds);
  const humanPoolSelection = usePreferencesStore((s) => s.humanPoolSelection);
  const aiBracketFilter = usePreferencesStore((s) => s.aiBracketFilter);
  // cEDH is a table-wide toggle, not a per-seat difficulty: the v11 → v12
  // migration resets CEDH seats to their remembered difficulty, so reading the
  // persisted flag (as the AI setup does) keeps the human pool preview and
  // the deferred game-start draw in agreement. The resolver's
  // Commander-family guard makes this a no-op outside Commander formats.
  const tableCedh = usePreferencesStore((s) => s.cedhMode);
  // Reactive folder revision: pool membership memos below resolve through
  // this index so a deck moved between folders (here or in another tab)
  // recomputes instead of serving stale membership.
  const poolFolderIndex = usePoolFolderIndex();
  // The deferred human preview (tree, bracket base, counts, fallback)
  // derives from the full hoisted legal catalog — never the search-narrowed
  // display — so it matches what game start can draw. Present only in
  // single-player setup once the analysis lands; multiplayer select has no
  // AI context, so the pool selection applies alone there.
  const useLegalPreview = randomSelectionMode === "defer" && aiCatalog !== undefined;
  const legalBrackets = useMemo(
    () => new Map((aiCatalog?.candidates ?? []).map((candidate) => [candidate.id, candidate.bracket] as const)),
    [aiCatalog],
  );
  const legalBracketTags = useMemo(
    () =>
      new Map(
        (aiCatalog?.candidates ?? []).map(
          (candidate) =>
            [
              candidate.id,
              {
                bracket: candidate.bracket,
                declaredBracket: candidate.declaredBracket,
              } satisfies BracketTaggedCandidate,
            ] as const,
        ),
      ),
    [aiCatalog],
  );
  // An unsaved precon's estimated bracket lives under its `precon:` id. A
  // freshly saved copy gets a `saved:` id and has no estimate of its own until
  // the next catalog scan, so preserve the precon reading by display name.
  const preconBracketTagsByDeckName = useMemo(() => {
    const tags = new Map<string, BracketTaggedCandidate>();
    for (const candidate of aiCatalog?.candidates ?? []) {
      if (candidate.source.type !== "precon") continue;
      tags.set(PRECON_DECK_PREFIX + candidate.name, {
        bracket: candidate.bracket,
        declaredBracket: candidate.declaredBracket,
      });
    }
    return tags;
  }, [aiCatalog]);
  // The shared bracket constraint narrows the displayed deck grid in the same
  // Commander-family single-player setup where it narrows the random pools,
  // including cEDH precedence over any manual bracket selection.
  const deckBracketConstraint = useMemo<AiRandomPoolOptions | null>(
    () =>
      useLegalPreview && isCommanderFamilyFormat(selectedFormatForCompatibility ?? undefined)
        ? {
            bracketFilter: aiBracketFilter,
            cedhMode: tableCedh,
            selectedFormat: selectedFormatForCompatibility ?? null,
          }
        : null,
    [useLegalPreview, selectedFormatForCompatibility, aiBracketFilter, tableCedh],
  );

  const handleToggleStar = useCallback((name: string) => toggleStar(name), [toggleStar]);
  const handleAssignFolder = useCallback(
    (name: string, folderId: string | null) => assignDeck(name, folderId),
    [assignDeck],
  );
  const handleNewFolderForDeck = useCallback(
    (name: string) => {
      setFolderPrompt({ kind: "create-and-assign", deckName: name });
    },
    [],
  );
  const handleCreateFolder = useCallback(() => {
    setFolderPrompt({ kind: "create" });
  }, []);
  const handleRenameFolder = useCallback((id: string, currentName: string) => {
    setFolderPrompt({ kind: "rename", folderId: id, currentName });
  }, []);
  const handleFolderPromptConfirm = useCallback(
    (folderName: string) => {
      if (!folderPrompt) return;
      const prompt = folderPrompt;
      void (async () => {
        switch (prompt.kind) {
          case "create": {
            await createFolder(folderName);
            break;
          }
          case "create-and-assign": {
            await createFolder(folderName, prompt.deckName);
            break;
          }
          case "rename": {
            await renameFolder(prompt.folderId, folderName);
            break;
          }
        }
      })();
      setFolderPrompt(null);
    },
    [folderPrompt, createFolder, renameFolder],
  );
  const handleFolderPromptCancel = useCallback(() => {
    setFolderPrompt(null);
  }, []);
  const [folderPendingDelete, setFolderPendingDelete] = useState<{ id: string; name: string } | null>(
    null,
  );
  const handleDeleteFolder = useCallback((id: string, name: string) => {
    // Defer until after the popover menu click finishes so the portaled backdrop
    // doesn't receive the tail of the same pointer event.
    requestAnimationFrame(() => {
      setFolderPendingDelete({ id, name });
    });
  }, []);
  const confirmDeleteFolder = useCallback(() => {
    if (!folderPendingDelete) return;
    const { id } = folderPendingDelete;
    // The folder header (including its kebab launcher) disappears on delete.
    // Search is the nearest surviving deck control in both manage/select modes.
    searchInputRef.current?.focus();
    deleteFolder(id);
    // Drop the now-dead id from the persisted collapse set so it can't leak.
    setCollapsedFolderIds(collapsedFolderIds.filter((existing) => existing !== id));
    setFolderPendingDelete(null);
  }, [folderPendingDelete, deleteFolder, setCollapsedFolderIds, collapsedFolderIds]);
  const cancelDeleteFolder = useCallback(() => {
    setFolderPendingDelete(null);
  }, []);

  useEffect(() => {
    setActiveFilter(contextualFilter ?? "all");
  }, [contextualFilter]);

  useEffect(() => {
    setDeckNames(listSavedDeckNames());
  }, [selectedFormat]);

  // Cloud sync's applyRemote() overwrites the user-owned localStorage keys
  // in place (no page reload). Subscribe to the broadcast so the deck list
  // re-fetches when a peer device's snapshot lands. DECKS_CHANGED_EVENT covers this
  // tab's own writes, and the published decks loading after an earlier failure: the
  // fresh list rebuilds the catalog below even when it holds the same names.
  useEffect(() => {
    const refresh = () => setDeckNames(listSavedDeckNames());
    window.addEventListener(PROFILE_REPLACED_EVENT, refresh);
    window.addEventListener(DECKS_CHANGED_EVENT, refresh);
    return () => {
      window.removeEventListener(PROFILE_REPLACED_EVENT, refresh);
      window.removeEventListener(DECKS_CHANGED_EVENT, refresh);
    };
  }, []);

  useEffect(() => {
    setPreconDisplayCount(PRECON_PAGE_SIZE);
  }, [selectedFormatForCompatibility, searchQuery]);

  useEffect(() => {
    let cancelled = false;
    buildDeckCatalog({ savedDeckNames: deckNames, feedCache }).then((candidates) => {
      if (cancelled) return;
      setCatalogCandidates(candidates);
    });

    return () => {
      cancelled = true;
    };
  }, [deckNames, feedCache]);

  useEffect(() => {
    if (mode !== "select") return;
    if (!onSelectDeck) return;
    if (activeDeckName != null) return;
    const stored = localStorage.getItem(ACTIVE_DECK_KEY);
    if (!stored || !deckNames.includes(stored)) return;
    onSelectDeck(stored);
  }, [mode, activeDeckName, deckNames, onSelectDeck]);

  // The caller can select a deck it saved itself (the Duel Decks picker); list it
  // even when neither the format nor anything else here changed.
  useEffect(() => {
    if (mode !== "select" || !activeDeckName || deckNames.includes(activeDeckName)) return;
    const names = listSavedDeckNames();
    if (names.includes(activeDeckName)) setDeckNames(names);
  }, [mode, activeDeckName, deckNames]);

  const deckCandidatesByName = useMemo(() => {
    const decks = new Map<string, DeckCatalogCandidate>();
    for (const candidate of catalogCandidates) {
      // A Duel Deck stays in the catalog beside a saved copy of the same name; the
      // name belongs to the saved deck.
      if (candidate.source.type === "precon" && decks.has(candidate.name)) continue;
      decks.set(candidate.name, candidate);
    }
    return decks;
  }, [catalogCandidates]);
  const deckBracketTagsByName = useMemo(() => {
    const brackets = new Map<string, BracketTaggedCandidate>();
    for (const deckName of deckNames) {
      const candidate = deckCandidatesByName.get(deckName);
      const id = candidate?.id ?? savedDeckCatalogId(deckName);
      const catalogTag = legalBracketTags.get(id);
      const preconTag = deckName.startsWith(PRECON_DECK_PREFIX)
        ? preconBracketTagsByDeckName.get(deckName)
        : undefined;
      const catalogHasOwnTag =
        catalogTag !== undefined &&
        (catalogTag.bracket !== null || catalogTag.declaredBracket !== null);
      const preconPreservesDeclaration =
        preconTag !== undefined &&
        preconTag.declaredBracket !== null &&
        (catalogTag === undefined || catalogTag.declaredBracket === null);
      const usePreconTag =
        preconTag !== undefined && (!catalogHasOwnTag || preconPreservesDeclaration);
      brackets.set(
        deckName,
        usePreconTag
          ? preconTag
          : catalogTag ?? {
            bracket: candidate?.bracket ?? null,
            declaredBracket: candidate?.bracket ?? null,
          },
      );
    }
    return brackets;
  }, [deckNames, deckCandidatesByName, legalBracketTags, preconBracketTagsByDeckName]);
  const deckNamesKey = deckNames.join("\0");

  useEffect(() => {
    compatibilityGeneration.current += 1;
    pendingCompatibility.current.clear();
    pendingCoverage.current.clear();
    completedCoverage.current.clear();
    coverageInFlight.current = false;
    setCompatibilities({});
    setCompatibilityError(null);
    setIsEvaluating(false);
    setCompatibilityStatus(null);
    setDeckScanIndex(0);
    setCoverageStatus(null);
  }, [deckNamesKey, selectedFormatForCompatibility, selectedMatchType]);

  // Push up ONLY the active deck's compat result, not the whole map. Parent
  // re-renders only when the selected deck's compat actually changes; scanner
  // updates for non-selected decks no-op at React's useState bail-out (object
  // refs for other entries are preserved by the spread in setCompatibilities).
  useEffect(() => {
    const next = activeDeckName ? (compatibilities[activeDeckName] ?? null) : null;
    onActiveDeckCompatChange?.(next);
  }, [activeDeckName, compatibilities, onActiveDeckCompatChange]);

  const searchedDeckNames = useMemo(() => {
    if (!searchQuery) return deckNames;
    const q = searchQuery.toLowerCase();
    return deckNames.filter((name) => name.toLowerCase().includes(q));
  }, [deckNames, searchQuery]);

  const unknownFormatDeckNames = useMemo(() => {
    if (!requiresCompatibilityFilter || !selectedFormatForCompatibility) return [];
    if (!activeDeckName || !searchedDeckNames.includes(activeDeckName)) return [];
    const candidate = deckCandidatesByName.get(activeDeckName);
    return candidate && candidate.knownFormat == null ? [activeDeckName] : [];
  }, [
    activeDeckName,
    deckCandidatesByName,
    requiresCompatibilityFilter,
    searchedDeckNames,
    selectedFormatForCompatibility,
  ]);
  const unknownFormatDeckNamesKey = unknownFormatDeckNames.join("\0");

  useEffect(() => {
    setDeckScanIndex(0);
  }, [unknownFormatDeckNamesKey, requiresCompatibilityFilter, selectedFormatForCompatibility, selectedMatchType]);

  useEffect(() => {
    if (!requiresCompatibilityFilter || !selectedFormatForCompatibility) return;
    if (deckScanIndex >= unknownFormatDeckNames.length) return;

    let cancelled = false;
    const generation = compatibilityGeneration.current;
    const batchNames = unknownFormatDeckNames.slice(deckScanIndex, deckScanIndex + DECK_SCAN_BATCH_SIZE);
    const batch = batchNames.flatMap((name) => {
      const candidate = deckCandidatesByName.get(name);
      return candidate
        && compatibilities[name]?.selected_format_compatible == null
        && !pendingCompatibility.current.has(name)
        ? [{ name, deck: candidate.deck }]
        : [];
    });
    if (batch.length === 0) {
      setDeckScanIndex((index) => index + batchNames.length);
      return;
    }

    setIsEvaluating(true);
    const deckName = batch[0]?.name ?? t("myDecks.status.fallbackUserDeck");
    for (const { name } of batch) {
      pendingCompatibility.current.add(name);
    }
    setCompatibilityStatus(t("myDecks.status.checkingDeck", { deck: deckName }));

    evaluateDeckCompatibilityBatch(batch, {
      selectedFormat: selectedFormatForCompatibility,
      selectedMatchType,
      summaryOnly: true,
      onStatus: (status) => {
        if (cancelled || generation !== compatibilityGeneration.current) return;
        if (status === "starting-worker") setCompatibilityStatus(t("myDecks.status.startingWorker"));
        if (status === "loading-card-database") setCompatibilityStatus(t("myDecks.status.loadingDatabase"));
        if (status === "checking-deck") setCompatibilityStatus(t("myDecks.status.checkingDeck", { deck: deckName }));
      },
      onResult: (name, result) => {
        if (cancelled || generation !== compatibilityGeneration.current) return;
        setCompatibilityStatus(t("myDecks.status.checkedDeck", { deck: name }));
        setCompatibilities((current) => {
          const next = { ...current, [name]: result };
          return next;
        });
      },
    }).then((results) => {
      if (cancelled || generation !== compatibilityGeneration.current) return;
      setCompatibilities((current) => {
        const next = { ...current, ...results };
        return next;
      });
      setCompatibilityError(null);
      setDeckScanIndex((index) => index + batchNames.length);
    }).catch((error) => {
      if (cancelled || generation !== compatibilityGeneration.current) return;
      setCompatibilityError(error instanceof Error ? error.message : String(error));
      setDeckScanIndex((index) => index + batchNames.length);
    }).finally(() => {
      if (cancelled || generation !== compatibilityGeneration.current) return;
      for (const { name } of batch) {
        pendingCompatibility.current.delete(name);
      }
      setCompatibilityStatus(null);
      setIsEvaluating(pendingCompatibility.current.size > 0);
    });

    return () => {
      cancelled = true;
    };
  }, [
    compatibilities,
    deckCandidatesByName,
    deckScanIndex,
    requiresCompatibilityFilter,
    selectedFormatForCompatibility,
    selectedMatchType,
    t,
    unknownFormatDeckNames,
  ]);

  const filteredDeckNames = useMemo(() => {
    return searchedDeckNames.filter((deckName) => {
      const compatibility = compatibilities[deckName];
      const knownFormat = deckCandidatesByName.get(deckName)?.knownFormat;
      if (requiresCompatibilityFilter && knownFormat === selectedFormatForCompatibility) return true;
      if (requiresCompatibilityFilter && !compatibility && getDeckFeedOrigin(deckName) == null) return true;
      if (!compatibility) return !requiresCompatibilityFilter;

      const selectedFormatCompatible = compatibility.selected_format_compatible;
      if (contextualFilter && activeFilter === contextualFilter && selectedFormatCompatible != null) {
        return selectedFormatCompatible;
      }

      if (activeFilter !== "all" && selectedFormatCompatible != null) {
        return selectedFormatCompatible;
      }
      return true;
    });
  }, [
    searchedDeckNames,
    compatibilities,
    activeFilter,
    contextualFilter,
    deckCandidatesByName,
    requiresCompatibilityFilter,
    selectedFormatForCompatibility,
  ]);

  const searchFiltered = useMemo(() => {
    if (deckBracketConstraint === null) return filteredDeckNames;
    return filteredDeckNames.filter((deckName) => {
      const tag = deckBracketTagsByName.get(deckName);
      return tag !== undefined && candidateMatchesBracketConstraint(tag, deckBracketConstraint);
    });
  }, [filteredDeckNames, deckBracketTagsByName, deckBracketConstraint]);

  const sourceFilteredDeckNames = useMemo(() => {
    if (mode !== "select" || selectSourceFilter === "all") return searchFiltered;
    return searchFiltered.filter((deckName) => {
      const feedOrigin = getDeckFeedOrigin(deckName);
      const savedPrecon = savedPreconSetCode(deckName) != null;
      if (selectSourceFilter === "feed") return feedOrigin != null;
      if (selectSourceFilter === "user") return feedOrigin == null && !savedPrecon;
      return feedOrigin == null && savedPreconMatchesSetFilter(deckName, preconSetFilter);
    });
  }, [mode, preconSetFilter, searchFiltered, selectSourceFilter]);

  // The format a precon is sold for does not settle whether it can play best of three, so
  // there the engine is asked, and none is offered until it has answered.
  useEffect(() => {
    if (selectedMatchType !== "Bo3" || !selectedFormatForCompatibility) return;
    const published = catalogCandidates.filter((candidate) =>
      candidate.source.type === "precon" && candidate.knownFormat === selectedFormatForCompatibility);
    if (published.length === 0) return;
    let cancelled = false;
    evaluateDeckCompatibilityBatch(published.map(({ id, deck }) => ({ name: id, deck })), {
      selectedFormat: selectedFormatForCompatibility,
      selectedMatchType,
      summaryOnly: true,
    }).then((results) => {
      if (cancelled) return;
      setBestOfThreePrecons({
        format: selectedFormatForCompatibility,
        ids: new Set(published.flatMap(({ id }) => (results[id]?.selected_format_compatible ? [id] : []))),
      });
    }).catch((error) => {
      if (!cancelled) setCompatibilityError(error instanceof Error ? error.message : String(error));
    });
    return () => {
      cancelled = true;
    };
  }, [catalogCandidates, selectedFormatForCompatibility, selectedMatchType]);

  // Precons are offered only under the format their product line is played in.
  const filteredPreconCandidates = useMemo(() => {
    if (!selectedFormatForCompatibility) return [];
    const saved = new Set(deckNames);
    const q = searchQuery.toLowerCase();
    return catalogCandidates
      .filter((candidate) =>
        candidate.source.type === "precon" && candidate.knownFormat === selectedFormatForCompatibility)
      .filter((candidate) => selectedMatchType !== "Bo3"
        || (bestOfThreePrecons?.format === selectedFormatForCompatibility && bestOfThreePrecons.ids.has(candidate.id)))
      .filter((candidate) => {
        const prefixed = PRECON_DECK_PREFIX + candidate.name;
        if (saved.has(prefixed) || saved.has(candidate.name)) return false;
        return !q || prefixed.toLowerCase().includes(q);
      })
      .sort((a, b) => {
        const dateCompare = (b.source.type === "precon" ? b.source.releaseDate ?? "" : "")
          .localeCompare(a.source.type === "precon" ? a.source.releaseDate ?? "" : "");
        return dateCompare || a.name.localeCompare(b.name);
      });
  }, [bestOfThreePrecons, catalogCandidates, deckNames, searchQuery, selectedFormatForCompatibility, selectedMatchType]);

  const legalPreconCandidates = useMemo(() => {
    if (deckBracketConstraint === null) return filteredPreconCandidates;
    const bracketFilterActive =
      deckBracketConstraint.cedhMode || deckBracketConstraint.bracketFilter.length > 0;
    return filteredPreconCandidates.filter((candidate) => {
      const tag = legalBracketTags.get(candidate.id);
      if (tag === undefined) return !bracketFilterActive;
      return candidateMatchesBracketConstraint(tag, deckBracketConstraint);
    });
  }, [
    filteredPreconCandidates,
    deckBracketConstraint,
    legalBracketTags,
  ]);

  // Sets are listed before the bracket filter narrows the grid, so turning a
  // bracket on and off keeps the selected set.
  const preconSetMenuItems = useMemo(() => {
    const codes = Array.from(new Set(
      [
        ...filteredPreconCandidates.flatMap((candidate) =>
          candidate.source.type === "precon" ? [candidate.source.code] : [],
        ),
        ...filteredDeckNames.flatMap((deckName) => savedPreconSetCode(deckName) ?? []),
      ],
    )).sort((a, b) => a.localeCompare(b));
    return [
      { value: PRECON_SET_ALL, label: t("myDecks.preconSetFilterAll") },
      ...codes.map((code) => ({ value: code, label: code })),
    ];
  }, [filteredDeckNames, filteredPreconCandidates, t]);

  const preconSetMenuLabel =
    preconSetMenuItems.find((item) => item.value === preconSetFilter)?.label
    ?? t("myDecks.preconSetFilterAll");

  useEffect(() => {
    if (preconSetFilter === PRECON_SET_ALL) return;
    if (preconSetMenuItems.some((item) => item.value === preconSetFilter)) return;
    setPreconSetFilter(PRECON_SET_ALL);
  }, [preconSetFilter, preconSetMenuItems]);

  const visiblePreconCandidates = useMemo(() => {
    if (mode === "select" && selectSourceFilter !== "all" && selectSourceFilter !== "precon") {
      return [];
    }
    if (preconSetFilter === PRECON_SET_ALL) return legalPreconCandidates;
    return legalPreconCandidates.filter((candidate) =>
      candidate.source.type === "precon" && candidate.source.code === preconSetFilter,
    );
  }, [legalPreconCandidates, mode, preconSetFilter, selectSourceFilter]);

  const legalPreconByName = useMemo(() => {
    const entries = visiblePreconCandidates.map((candidate) => [
      PRECON_DECK_PREFIX + candidate.name,
      candidate,
    ] as const);
    return new Map(entries);
  }, [visiblePreconCandidates]);

  const preconDeckNames = useMemo(() => {
    return Array.from(legalPreconByName.keys());
  }, [legalPreconByName]);

  const displayedPreconDeckNames = useMemo(
    () => preconDeckNames.slice(0, preconDisplayCount),
    [preconDeckNames, preconDisplayCount],
  );

  const { userDecks, bundledDecks } = useMemo(() => {
    const dir = sortAsc ? 1 : -1;
    const sortNames = (names: string[]): string[] => {
      if (activeSort === "alpha") return [...names].sort((a, b) => a.localeCompare(b) * dir);
      if (activeSort === "format") {
        return [...names].sort((a, b) => {
          const compatA = compatibilities[a]?.selected_format_compatible;
          const compatB = compatibilities[b]?.selected_format_compatible;
          const scoreA = compatA === true ? 0 : compatA === false ? 2 : 1;
          const scoreB = compatB === true ? 0 : compatB === false ? 2 : 1;
          if (scoreA !== scoreB) return (scoreA - scoreB) * dir;
          return a.localeCompare(b);
        });
      }
      return [...names].sort((a, b) => {
        const metaA = getDeckMeta(a);
        const metaB = getDeckMeta(b);
        const scoreA = Math.max(metaA?.lastPlayedAt ?? 0, metaA?.addedAt ?? 0);
        const scoreB = Math.max(metaB?.lastPlayedAt ?? 0, metaB?.addedAt ?? 0);
        return (scoreA - scoreB) * dir;
      });
    };

    const user: string[] = [];
    const bundled: string[] = [];
    for (const name of sourceFilteredDeckNames) {
      if (isBundledDeck(name)) {
        bundled.push(name);
      } else {
        user.push(name);
      }
    }
    return {
      userDecks: sortNames(user),
      bundledDecks: sortNames(bundled),
    };
  }, [sourceFilteredDeckNames, activeSort, sortAsc, compatibilities]);

  // Credit each attributed feed whose decks the grid lists; its tiles are
  // buttons, so the linked credit sits below the grid rather than on them.
  const gridAttributions = useMemo(() => {
    const feedIds = new Set(bundledDecks.map(getDeckFeedOrigin));
    return FEED_REGISTRY.flatMap((source) =>
      source.attribution && feedIds.has(source.id) ? [source.attribution] : [],
    );
  }, [bundledDecks]);

  const randomDeckSelected = activeDeckName === RANDOM_DECK_SELECTION;
  const noDeckSelected = mode === "select"
    ? !activeDeckName || (
      !randomDeckSelected &&
      !sourceFilteredDeckNames.includes(activeDeckName) &&
      !preconDeckNames.includes(activeDeckName)
    )
    : false;
  const selectedDeckLabel = mode === "select"
    && activeDeckName
    && (randomDeckSelected || sourceFilteredDeckNames.includes(activeDeckName) || preconDeckNames.includes(activeDeckName))
    ? (randomDeckSelected ? t("myDecks.randomDeckTile") : activeDeckName)
    : null;
  const visibleDeckCount = sourceFilteredDeckNames.length + preconDeckNames.length;
  const randomBaseCandidates = useMemo<SelectableRandomDeckCandidate[]>(() => {
    if (mode !== "select") return [];
    return [...sourceFilteredDeckNames, ...preconDeckNames].map((deckName) => {
      const candidate = deckCandidatesByName.get(deckName) ?? legalPreconByName.get(deckName);
      const id = candidate?.id ?? savedDeckCatalogId(deckName);
      return {
        id,
        name: deckName,
        deckName,
        source: candidate?.source ?? { type: "saved" },
        knownFormat: candidate?.knownFormat,
        compatibility: compatibilities[deckName] ?? null,
        bracket: legalBrackets.get(id) ?? null,
      };
    });
  }, [
    legalBrackets,
    compatibilities,
    deckCandidatesByName,
    legalPreconByName,
    mode,
    preconDeckNames,
    sourceFilteredDeckNames,
  ]);
  // The human pool curation narrows the Random pick, falling back when the
  // selection matches nothing (the tree below warns). In single-player setup
  // the shared bracket-then-curation layering applies so your deck lands in
  // the same bracket(s) as the AI seats.
  const randomSelectableCandidates = useMemo(() => {
    if (useLegalPreview && aiCatalog) {
      return resolveRandomDrawPool(
        withCatalogSavedNames(aiCatalog.candidates),
        {
          bracketFilter: aiBracketFilter,
          cedhMode: tableCedh,
          selectedFormat: selectedFormatForCompatibility ?? null,
          poolSelection: humanPoolSelection,
        },
        poolFolderIndex,
      ).pool;
    }
    if (isPoolSelectionEmpty(humanPoolSelection)) return randomBaseCandidates;
    const keep = new Set(
      applyPoolSelection(
        withCatalogSavedNames(randomBaseCandidates),
        humanPoolSelection,
        poolFolderIndex,
      ).pool.map((candidate) => candidate.id),
    );
    return randomBaseCandidates.filter((candidate) => keep.has(candidate.id));
  }, [
    aiBracketFilter,
    aiCatalog,
    humanPoolSelection,
    poolFolderIndex,
    randomBaseCandidates,
    selectedFormatForCompatibility,
    tableCedh,
    useLegalPreview,
  ]);
  // Deferred preview legality: game start draws the human Random deck from
  // the full completed legal catalog, so the deferred tree/base/counts use
  // that same universe directly — intersecting the search-narrowed display
  // with legal membership cannot restore legal decks search already removed.
  // Tiles, search, and immediate mode keep the display universe.
  const poolTreeItems = useMemo<(PoolCandidate & BracketTaggedCandidate)[]>(() => {
    if (useLegalPreview && aiCatalog) return withCatalogSavedNames(aiCatalog.candidates);
    return withCatalogSavedNames(randomBaseCandidates);
  }, [useLegalPreview, aiCatalog, randomBaseCandidates]);
  // Complete toggleable universe for folder toggles: the display base above
  // is narrowed by search/source/set filters, but a toggle clears overrides
  // for every true group member — including saved-duplicate precons, whose
  // catalog id still draws and still holds explicit overrides even though
  // the tiles show the saved copy. Every display filter is ignored here.
  const poolCompleteItems = useMemo(() => {
    if (mode !== "select") return [];
    return withCatalogSavedNames(
      catalogCandidates.map((candidate) => {
        const deckName = candidate.source.type === "precon"
          ? PRECON_DECK_PREFIX + candidate.name
          : candidate.name;
        return {
          id: candidate.id,
          name: deckName,
          deckName,
          source: candidate.source,
          knownFormat: candidate.knownFormat,
          compatibility: compatibilities[deckName] ?? null,
          bracket: legalBrackets.get(candidate.id) ?? null,
        };
      }),
    );
  }, [legalBrackets, catalogCandidates, compatibilities, mode]);
  // Raw toggleable universe for folder toggles in deferred mode: group
  // membership comes from the complete catalog (every saved, feed, and
  // precon deck regardless of format or legality), so an override on a
  // currently-unlisted deck cannot survive a folder-wide unselect — with no
  // display-only deduplication: a saved-duplicate precon keeps its catalog
  // id here because the tree still lists it and the draw still serves it.
  // Display, counts, and the draw itself stay on the legal `poolTreeItems`
  // universe.
  const poolToggleItems = useMemo(() => {
    if (!useLegalPreview || !aiCatalog) return poolCompleteItems;
    return withCatalogSavedNames(
      aiCatalog.allCandidates.map((candidate) => {
        const deckName = candidate.source.type === "precon"
          ? PRECON_DECK_PREFIX + candidate.name
          : candidate.name;
        return {
          id: candidate.id,
          name: deckName,
          deckName,
          source: candidate.source,
          knownFormat: candidate.knownFormat,
          compatibility: compatibilities[deckName] ?? null,
          bracket: legalBrackets.get(candidate.id) ?? null,
        };
      }),
    );
  }, [useLegalPreview, aiCatalog, poolCompleteItems, compatibilities, legalBrackets]);
  const poolBaseIds = useMemo(
    () =>
      useLegalPreview
        ? new Set(
            resolveBracketDrawBase(poolTreeItems, {
              bracketFilter: aiBracketFilter,
              cedhMode: tableCedh,
              selectedFormat: selectedFormatForCompatibility ?? null,
            }).map((candidate) => candidate.id),
          )
        : undefined,
    [
      aiBracketFilter,
      poolTreeItems,
      selectedFormatForCompatibility,
      tableCedh,
      useLegalPreview,
    ],
  );
  const humanPoolConflict = useMemo(() => {
    if (!useLegalPreview || !poolBaseIds) return null;
    const summary = summarizePoolSelection(poolTreeItems, humanPoolSelection, poolBaseIds, poolFolderIndex);
    return summary.selected > 0 && summary.playable === 0 && summary.baseSize > 0 ? summary : null;
  }, [useLegalPreview, poolTreeItems, humanPoolSelection, poolBaseIds, poolFolderIndex]);
  const userDeckScanTotal = requiresCompatibilityFilter ? unknownFormatDeckNames.length : 0;
  const userDeckScanCompleted = Math.min(deckScanIndex, userDeckScanTotal);
  const isScanningUserDecks = userDeckScanCompleted < userDeckScanTotal;
  const subscriptionVisibleDeckNames = useMemo(() => {
    if (activeTab !== "subscriptions" || mode !== "manage") return [];
    return listSubscriptions().flatMap((sub) =>
      [...(feedCache[sub.sourceId]?.decks ?? [])]
        .sort((a, b) => a.name.localeCompare(b.name))
        .map((deck) => deck.name),
    );
  }, [activeTab, feedCache, mode]);
  const visibleCoverageDeckNames = useMemo(() => {
    const mainGridDecks = activeTab === "subscriptions" && mode === "manage"
      ? subscriptionVisibleDeckNames
      : [...userDecks, ...bundledDecks, ...displayedPreconDeckNames];
    return mainGridDecks.filter((deckName) => {
      const existing = compatibilities[deckName];
      if (existing?.coverage) return false;
      if (pendingCoverage.current.has(deckName)) return false;
      if (completedCoverage.current.has(deckName)) return false;
      return deckCandidatesByName.has(deckName)
        || legalPreconByName.has(deckName);
    });
  }, [
    activeTab,
    bundledDecks,
    compatibilities,
    deckCandidatesByName,
    displayedPreconDeckNames,
    legalPreconByName,
    mode,
    subscriptionVisibleDeckNames,
    userDecks,
  ]);

  useEffect(() => {
    if (isScanningUserDecks) return;
    if (coverageInFlight.current) return;
    if (visibleCoverageDeckNames.length === 0) return;

    const batchNames = visibleCoverageDeckNames.slice(0, COVERAGE_SCAN_BATCH_SIZE);
    const syntheticResults: Record<string, DeckCompatibilityResult> = {};
    const batch = batchNames.flatMap((name) => {
      const candidate = deckCandidatesByName.get(name) ?? legalPreconByName.get(name);
      if (!candidate || pendingCoverage.current.has(name)) return [];

      // Commander precons are read from the catalog without an engine call. Duel Decks are
      // evaluated: their basic lands do not always give their color identity.
      if (candidate.coveragePct != null && !(candidate.preconDeck && isDuelDeck(candidate.preconDeck))) {
        completedCoverage.current.add(name);
        syntheticResults[name] = {
          standard: { compatible: candidate.knownFormat === "Standard", reasons: [] },
          commander: { compatible: candidate.knownFormat === "Commander", reasons: [] },
          // Mirror engine deck_validation: a deck that declares a commander is
          // never BO3-ready — its sideboard slot is the builder's Maybeboard
          // (CR 903.5f), dropped at game load. Keep this in sync with
          // `evaluate_deck_compatibility` in deck_validation.rs.
          bo3_ready:
            candidate.deck.sideboard.length > 0 &&
            (candidate.deck.commander?.length ?? 0) === 0,
          unknown_cards: [],
          selected_format_compatible: selectedFormatForCompatibility
            ? candidate.knownFormat === selectedFormatForCompatibility
            : null,
          selected_format_reasons: [],
          color_identity: getPreconColorIdentity(candidate.preconDeck),
          color_distribution: [],
          coverage: coverageFromPct(candidate.coveragePct),
        };
        return [];
      }

      pendingCoverage.current.add(name);
      return [{ name, deck: candidate.deck }];
    });

    if (Object.keys(syntheticResults).length > 0) {
      setCompatibilities((current) => ({ ...current, ...syntheticResults }));
    }
    if (batch.length === 0) {
      setCoverageQueueVersion((version) => version + 1);
      return;
    }

    const generation = compatibilityGeneration.current;
    coverageInFlight.current = true;
    setIsEvaluating(true);
    const firstName = batch[0]?.name ?? t("myDecks.status.fallbackVisibleDeck");
    setCoverageStatus({ deckName: firstName, remaining: visibleCoverageDeckNames.length });
    setCompatibilityStatus(t("myDecks.status.loadingCoverage", { deck: firstName }));

    evaluateDeckCompatibilityBatch(batch, {
      selectedFormat: selectedFormatForCompatibility,
      selectedMatchType,
      onStatus: (status, statusDeckName) => {
        if (generation !== compatibilityGeneration.current) return;
        const currentDeckName = statusDeckName ?? firstName;
        if (status === "starting-worker") setCompatibilityStatus(t("myDecks.status.startingWorker"));
        if (status === "loading-card-database") setCompatibilityStatus(t("myDecks.status.loadingDatabase"));
        if (status === "checking-deck") setCompatibilityStatus(t("myDecks.status.loadingCoverage", { deck: currentDeckName }));
      },
      onResult: (name, result) => {
        if (generation !== compatibilityGeneration.current) return;
        completedCoverage.current.add(name);
        setCompatibilities((current) => ({ ...current, [name]: result }));
      },
    }).then((results) => {
      if (generation !== compatibilityGeneration.current) return;
      for (const name of Object.keys(results)) {
        completedCoverage.current.add(name);
      }
      setCompatibilityError(null);
    }).catch((error) => {
      if (generation !== compatibilityGeneration.current) return;
      setCompatibilityError(error instanceof Error ? error.message : String(error));
    }).finally(() => {
      for (const { name } of batch) pendingCoverage.current.delete(name);
      coverageInFlight.current = false;
      if (generation !== compatibilityGeneration.current) return;
      setCompatibilityStatus(null);
      setCoverageStatus(null);
      setIsEvaluating(pendingCompatibility.current.size > 0 || pendingCoverage.current.size > 0);
      setCoverageQueueVersion((version) => version + 1);
    });
  }, [
    coverageQueueVersion,
    deckCandidatesByName,
    isScanningUserDecks,
    legalPreconByName,
    selectedFormatForCompatibility,
    selectedMatchType,
    t,
    visibleCoverageDeckNames,
  ]);

  const coverageScanTotal = coverageStatus?.remaining ?? visibleCoverageDeckNames.length;
  const isScanningCoverage = coverageScanTotal > 0 || pendingCoverage.current.size > 0;
  const showEvaluationStatus = mode === "manage"
    && (isScanningUserDecks || isScanningCoverage || (isEvaluating && !requiresCompatibilityFilter));

  /** Resolves false only when saving the precon was refused; the deck must not be selected then. */
  const materializePreconDeck = useCallback(async (deckName: string): Promise<boolean> => {
    const candidate = legalPreconByName.get(deckName);
    if (!candidate || candidate.source.type !== "precon") return true;
    const saved = await attemptSavedDeckWrite("save", () =>
      savePreconDeck(deckName, preconCandidateToDeckEntry(candidate), { type: "replace" }),
    );
    if (!saved.ok) return false;
    setDeckNames(listSavedDeckNames());
    return true;
  }, [legalPreconByName]);

  // Bumped by every select-mode choice, so a choice whose precon save or random pick finishes after a newer choice does not select.
  const selectionRequest = useRef(0);
  // A choice pending when this surface unmounts (e.g. the caller navigated
  // away) must not select once it finishes either.
  useEffect(() => {
    return () => {
      selectionRequest.current += 1;
    };
  }, []);

  const handleTileClick = useCallback(async (deckName: string) => {
    if (mode === "manage") {
      onEditDeck?.(deckName);
      return;
    }
    const request = ++selectionRequest.current;
    if (!(await materializePreconDeck(deckName))) return;
    if (request !== selectionRequest.current) return;
    onSelectDeck?.(deckName);
  }, [materializePreconDeck, mode, onEditDeck, onSelectDeck]);

  const handleRandomDeckClick = useCallback(async () => {
    if (mode !== "select" || randomSelectableCandidates.length === 0 || isPickingRandomDeck) return;
    const request = ++selectionRequest.current;
    if (randomSelectionMode === "defer") {
      onSelectDeck?.(RANDOM_DECK_SELECTION);
      return;
    }

    setIsPickingRandomDeck(true);
    let nextCompatibilities = compatibilities;
    try {
      if (selectedFormatForCompatibility) {
        // Legality resolves across the FULL display base before curation:
        // validating only the narrowed array could discover that its sole
        // deck is incompatible and then be forced to pick it anyway, while a
        // legal deck sits outside the narrowed array.
        const unknownCandidates = randomBaseCandidates.flatMap(({ deckName }) => {
          const candidate = deckCandidatesByName.get(deckName) ?? legalPreconByName.get(deckName);
          if (!candidate || candidate.knownFormat != null) return [];
          if (compatibilities[deckName]?.selected_format_compatible != null) return [];
          return [{ name: deckName, deck: candidate.deck }];
        });

        if (unknownCandidates.length > 0) {
          setCompatibilityStatus(t("myDecks.status.checkingRandom"));
          const results = await evaluateDeckCompatibilityBatch(unknownCandidates, {
            selectedFormat: selectedFormatForCompatibility,
            selectedMatchType,
            summaryOnly: true,
          });
          nextCompatibilities = { ...compatibilities, ...results };
          setCompatibilities(nextCompatibilities);
          setCompatibilityError(null);
        }
      }
    } catch (error) {
      setCompatibilityError(error instanceof Error ? error.message : String(error));
    } finally {
      setCompatibilityStatus(null);
      setIsPickingRandomDeck(false);
    }

    const validatedBase = randomBaseCandidates.map((candidate) => ({
      ...candidate,
      compatibility: nextCompatibilities[candidate.deckName] ?? candidate.compatibility,
    }));
    const curatedIds = new Set(randomSelectableCandidates.map((candidate) => candidate.id));
    const curated = validatedBase.filter((candidate) => curatedIds.has(candidate.id));
    // A curation whose best deck is worse than the base's best falls back to
    // the full validated base, judged by the same tier authority the picker
    // uses below — so the fallback can only ever improve legality. Tiers 0
    // (known-format match) and 1 (compatibility-confirmed) are both fully
    // legal and compare equivalently here: a curation holding a legal deck is
    // never abandoned for an excluded deck that merely ranks higher.
    const fallbackTier = (tier: number): number => (tier <= 1 ? 0 : tier);
    const bestFallbackTier = (list: RandomDeckCandidate[]): number =>
      Math.min(
        ...list.map((candidate) =>
          fallbackTier(randomDeckPriority(candidate, selectedFormatForCompatibility))
        ),
      );
    const pool = curated.length > 0 && bestFallbackTier(curated) <= bestFallbackTier(validatedBase)
      ? curated
      : validatedBase;
    const pick = pickRandomDeckCandidate(pool, { selectedFormat: selectedFormatForCompatibility });
    if (pick && request === selectionRequest.current) handleTileClick(pick.deckName);
  }, [
    compatibilities,
    deckCandidatesByName,
    handleTileClick,
    isPickingRandomDeck,
    legalPreconByName,
    mode,
    onSelectDeck,
    randomBaseCandidates,
    randomSelectableCandidates,
    randomSelectionMode,
    selectedFormatForCompatibility,
    selectedMatchType,
    t,
  ]);

  const handleImported = (name: string, names: string[], session: ImportSession) => {
    setDeckNames(names);
    if (mode === "select" && session === "open") {
      selectionRequest.current += 1;
      onSelectDeck?.(name);
    }
  };

  const handleRefreshAll = async () => {
    if (effectiveOffline) return;
    setIsRefreshing(true);
    try {
      const refreshed = await attemptSavedDeckWrite("updateFeeds", refreshAllFeeds);
      if (refreshed.ok) setDeckNames(listSavedDeckNames());
    } finally {
      setIsRefreshing(false);
    }
  };

  const handleAdoptDeck = useCallback(async (deckName: string) => {
    const newName = prompt(t("myDecks.saveAsPrompt"), deckName);
    if (!newName) return;
    const adopted = await attemptSavedDeckWrite("save", () => adoptFeedDeck(deckName, newName));
    if (adopted.ok) setDeckNames(listSavedDeckNames());
  }, [t]);

  const handleDeleteDeck = useCallback(async (deckName: string) => {
    const deck = captureSavedDeck(deckName);
    if (deck.raw === null) {
      // The precon section wires its tiles to this same handler, and a precon that is not
      // saved (the common case) names nothing here — deleteDeck would refuse it as "changed".
      setDeckNames(listSavedDeckNames());
      return;
    }
    const deleted = await attemptSavedDeckWrite("delete", () => withSavedDeckLibrary((txn) => deleteDeck(txn, deck)));
    if (deleted.ok) setDeckNames(listSavedDeckNames());
  }, []);

  const handleFeedManagerClose = () => {
    setShowFeedManager(false);
    setDeckNames(listSavedDeckNames());
  };

  // Group the user's own decks into Starred / folders / Unfiled. Bundled and
  // precon decks are separate immutable system folders, handled below.
  const groupedUserDecks = useMemo(() => group(userDecks), [group, userDecks]);
  const hasUserOrganization =
    folders.length > 0 || groupedUserDecks.starred.length > 0;
  const searching = searchQuery.trim().length > 0;

  const renderedSectionIds = useMemo(() => {
    const ids: string[] = [];
    if (hasUserOrganization) {
      if (groupedUserDecks.starred.length > 0) ids.push(STARRED_SECTION_ID);
      for (const { folder } of groupedUserDecks.folders) ids.push(folder.id);
      ids.push(UNFILED_SECTION_ID);
    }
    if (bundledDecks.length > 0) ids.push(STARTER_SECTION_ID);
    if (preconDeckNames.length > 0) ids.push(PRECON_SECTION_ID);
    return ids;
  }, [hasUserOrganization, groupedUserDecks, bundledDecks.length, preconDeckNames.length]);

  // A section is collapsed only when explicitly collapsed AND not overridden by
  // an active search (force-expand) or, in select mode, by holding the active
  // deck (so the current selection is never hidden).
  const isSectionCollapsed = useCallback(
    (id: string, sectionDeckNames: string[]): boolean => {
      if (searching) return false;
      if (
        mode === "select" &&
        activeDeckName != null &&
        sectionDeckNames.includes(activeDeckName)
      ) {
        return false;
      }
      return collapsedFolderIds.includes(id);
    },
    [searching, mode, activeDeckName, collapsedFolderIds],
  );

  // While a search is active every section is force-expanded (see
  // isSectionCollapsed), so toggling collapse would only mutate the persisted
  // set with no visible effect — and surprise the user once the search clears.
  // Make the chevron an honest no-op during search.
  const handleToggleSection = useCallback(
    (id: string) => {
      if (searching) return;
      toggleFolderCollapsed(id);
    },
    [searching, toggleFolderCollapsed],
  );

  const renderUserDeckTile = useCallback(
    (deckName: string) => {
      // Manage mode supplies the organize props (stable callbacks + folders ref,
      // primitive star/folder reads) so the tile's memo holds during scans;
      // select mode passes none, hiding the kebab.
      const manage = mode === "manage";
      const meta = manage ? getDeckMeta(deckName) : null;
      return (
        <SavedDeckTile
          key={deckName}
          deckName={deckName}
          isActive={deckName === activeDeckName}
          compatibility={compatibilities[deckName]}
          onTileClick={handleTileClick}
          onEditDeck={onEditDeck}
          onDeleteDeck={handleDeleteDeck}
          preconCandidate={legalPreconByName.get(deckName)}
          catalogCandidate={deckCandidatesByName.get(deckName)}
          folders={manage ? folders : undefined}
          starred={meta?.starred}
          currentFolderId={meta?.folderId}
          onToggleStar={manage ? handleToggleStar : undefined}
          onAssignFolder={manage ? handleAssignFolder : undefined}
          onNewFolder={manage ? handleNewFolderForDeck : undefined}
        />
      );
    },
    [
      mode,
      activeDeckName,
      compatibilities,
      handleTileClick,
      onEditDeck,
      handleDeleteDeck,
      legalPreconByName,
      deckCandidatesByName,
      folders,
      handleToggleStar,
      handleAssignFolder,
      handleNewFolderForDeck,
    ],
  );

  const Wrapper = bare ? "div" : MenuPanel;
  const wrapperClass = bare
    ? "flex w-full min-w-0 flex-col items-center gap-4"
    : "flex w-full min-w-0 max-w-5xl flex-col items-center gap-6 px-4 py-5";
  const importDeckTile = (
    <AddDeckTile
      label={t("myDecks.importDeckTile")}
      onClick={() => setShowImport(true)}
      icon={
        <path d="M10.75 4.75a.75.75 0 0 0-1.5 0v4.5h-4.5a.75.75 0 0 0 0 1.5h4.5v4.5a.75.75 0 0 0 1.5 0v-4.5h4.5a.75.75 0 0 0 0-1.5h-4.5v-4.5Z" />
      }
    />
  );
  const preconstructedDeckTile = (
    <AddDeckTile
      label={t("myDecks.preconstructedTile")}
      onClick={() => setShowPrecon(true)}
      icon={
        <path d="M3 3.5A1.5 1.5 0 0 1 4.5 2h7A1.5 1.5 0 0 1 13 3.5v13a1.5 1.5 0 0 1-1.5 1.5h-7A1.5 1.5 0 0 1 3 16.5v-13Zm11.25.5a.75.75 0 0 1 .75.75v11.5a.75.75 0 0 1-1.5 0V4.75a.75.75 0 0 1 .75-.75Zm2.5 1.5a.75.75 0 0 1 .75.75v8.5a.75.75 0 0 1-1.5 0v-8.5a.75.75 0 0 1 .75-.75Z" />
      }
    />
  );
  const deckEntryTiles = <>{importDeckTile}{preconstructedDeckTile}</>;
  const deckSelectionGrid = (
    <div className={DECK_GRID_CLASS}>
      {mode === "select" && (
        <AddDeckTile
          label={isPickingRandomDeck ? t("myDecks.randomDeckTileBusy") : t("myDecks.randomDeckTile")}
          onClick={() => void handleRandomDeckClick()}
          disabled={randomSelectableCandidates.length === 0 || isPickingRandomDeck}
          active={randomDeckSelected}
          icon={
            <path d="M5.75 3.5a3.25 3.25 0 0 0-3.25 3.25.75.75 0 0 0 1.5 0A1.75 1.75 0 0 1 5.75 5h6.69l-1.22 1.22a.75.75 0 1 0 1.06 1.06l2.5-2.5a.75.75 0 0 0 0-1.06l-2.5-2.5a.75.75 0 1 0-1.06 1.06L12.44 3.5H5.75Zm8.25 9.75A1.75 1.75 0 0 1 12.25 15H5.56l1.22-1.22a.75.75 0 1 0-1.06-1.06l-2.5 2.5a.75.75 0 0 0 0 1.06l2.5 2.5a.75.75 0 0 0 1.06-1.06L5.56 16.5h6.69a3.25 3.25 0 0 0 3.25-3.25.75.75 0 0 0-1.5 0Z" />
          }
        />
      )}
      {deckEntryTiles}
    </div>
  );
  const randomPoolControls = mode === "select" && (poolTreeItems.length > 0 || humanPoolConflict !== null) ? (
    <div className="flex flex-col gap-3">
      {poolTreeItems.length > 0 && (
        <RandomPoolTree
          pool="human"
          items={poolTreeItems}
          // Toggle membership is the complete raw universe in deferred
          // mode (as on the AI side): a folder toggle clears overrides
          // for every true group member, including decks the legal
          // display universe hides. Display items need the
          // search-independent display universe for totals instead.
          allItems={useLegalPreview ? poolToggleItems : poolCompleteItems}
          baseIds={poolBaseIds}
          showBracketFilter={
            useLegalPreview && isCommanderFamilyFormat(selectedFormatForCompatibility ?? undefined)
          }
        />
      )}
      {humanPoolConflict !== null && (
        <div role="status" className="rounded-lg border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-xs text-amber-200">
          {t("myDecks.poolBracketConflict", { selected: humanPoolConflict.selected, total: humanPoolConflict.baseSize })}
        </div>
      )}
    </div>
  ) : null;

  return (
    <Wrapper className={wrapperClass}>
      {!bare && (
      <div className="flex w-full flex-col items-stretch gap-3 sm:flex-row sm:items-center sm:justify-between">
        <div className="flex min-w-0 flex-col gap-3 sm:flex-row sm:items-center sm:gap-4">
          <h2 className="menu-display text-[1.9rem] leading-tight text-white">
            {mode === "manage" ? t("myDecks.headingManage") : t("myDecks.headingSelect")}
          </h2>
          {mode === "manage" && (
            <div
              role="group"
              aria-label={t("myDecks.headingManage")}
              className="inline-flex w-fit max-w-full rounded-lg border border-white/10 p-0.5"
            >
              <button
                type="button"
                aria-pressed={activeTab === "decks"}
                onClick={() => setActiveTab("decks")}
                className={`rounded-md px-3 py-3.5 text-xs font-medium whitespace-nowrap transition-colors sm:py-1.5 ${
                  activeTab === "decks"
                    ? "bg-white/10 text-white"
                    : "text-slate-400 hover:text-white"
                }`}
              >
                {t("myDecks.tabDecks")}
              </button>
              <button
                type="button"
                aria-pressed={activeTab === "subscriptions"}
                onClick={() => setActiveTab("subscriptions")}
                className={`rounded-md px-3 py-3.5 text-xs font-medium whitespace-nowrap transition-colors sm:py-1.5 ${
                  activeTab === "subscriptions"
                    ? "bg-white/10 text-white"
                    : "text-slate-400 hover:text-white"
                }`}
              >
                {t("myDecks.tabSubscriptions")}
              </button>
            </div>
          )}
        </div>
        {mode === "manage" && activeTab === "decks" && (
          <button
            onClick={onCreateDeck}
            className={`${menuButtonClass({ tone: "neutral", size: "sm" })} self-start sm:self-auto`}
          >
            {t("myDecks.createNew")}
          </button>
        )}
        {mode === "manage" && activeTab === "subscriptions" && (
          <div className="flex flex-wrap gap-2 self-start sm:self-auto">
            {effectiveOffline && (
              <p className="w-full text-xs text-amber-200 sm:w-auto sm:self-center">
                {t("feedManager.offlineUnavailable")}
              </p>
            )}
            <button
              onClick={handleRefreshAll}
              disabled={effectiveOffline || isRefreshing}
              className={menuButtonClass({ tone: "neutral", size: "sm", disabled: effectiveOffline || isRefreshing })}
            >
              {isRefreshing ? t("myDecks.refreshing") : t("myDecks.refreshAll")}
            </button>
            <button
              onClick={() => setShowFeedManager(true)}
              className={menuButtonClass({ tone: "neutral", size: "sm" })}
            >
              {t("myDecks.manageFeeds")}
            </button>
          </div>
        )}
      </div>
      )}

      {(activeTab === "decks" || mode === "select") && (<>
      {/* Search + filter/sort controls */}
      <div className="flex w-full min-w-0 flex-col items-stretch gap-2 sm:flex-row sm:flex-wrap sm:items-center">
        <div className="relative min-w-0 sm:w-[182px]">
          <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="currentColor" className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-slate-500">
            <path fillRule="evenodd" d="M9.965 11.026a5 5 0 1 1 1.06-1.06l2.755 2.754a.75.75 0 1 1-1.06 1.06l-2.755-2.754ZM10.5 7a3.5 3.5 0 1 1-7 0 3.5 3.5 0 0 1 7 0Z" clipRule="evenodd" />
          </svg>
          <input
            ref={searchInputRef}
            type="text"
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            placeholder={t("myDecks.searchPlaceholder")}
            className="w-full rounded-lg bg-black/30 py-1.5 pl-8 pr-3 text-xs text-slate-200 outline-none ring-1 ring-white/10 transition-colors placeholder:text-slate-500 focus:ring-white/20"
          />
        </div>

        {mode === "manage" && (
        <div className="flex w-full min-w-0 flex-col gap-2 sm:contents">
        <div className="flex min-w-0 w-full items-center gap-2 sm:w-[228px] sm:flex-none">
          <span className="shrink-0 text-[10px] font-semibold uppercase tracking-wider text-slate-500">
            {t("myDecks.formatLabel")}
          </span>
          <MenuSelect
            ariaLabel={t("myDecks.formatLabel")}
            label={formatMenuLabel}
            selectedValue={activeFilter}
            items={formatMenuItems}
            onSelect={(value) => setActiveFilter(value as DeckFilter)}
            wrapperClassName="min-w-0 flex-1 sm:w-44 sm:flex-none"
            className="min-h-[30px] rounded bg-black/30 px-2 py-1 text-xs text-slate-300 ring-1 ring-white/10 focus-visible:ring-white/20"
          />
          {activeFilterOption?.aetherhubUrl && (
            <a
              href={activeFilterOption.aetherhubUrl}
              target="_blank"
              rel="noopener noreferrer"
              className="shrink-0 rounded p-1 text-slate-500 transition-colors hover:bg-white/5 hover:text-slate-300"
              title={t("myDecks.browseAetherhub", { format: activeFilterOption.label })}
            >
              <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="currentColor" className="h-3.5 w-3.5">
                <path fillRule="evenodd" d="M4.5 2A2.5 2.5 0 0 0 2 4.5v7A2.5 2.5 0 0 0 4.5 14h7a2.5 2.5 0 0 0 2.5-2.5V9a.75.75 0 0 0-1.5 0v2.5a1 1 0 0 1-1 1h-7a1 1 0 0 1-1-1v-7a1 1 0 0 1 1-1H7a.75.75 0 0 0 0-1.5H4.5ZM9 2a.75.75 0 0 0 0 1.5h2.69L8.22 7.03a.75.75 0 1 0 1.06 1.06l3.47-3.47V7a.75.75 0 0 0 1.5 0V2H9Z" clipRule="evenodd" />
              </svg>
            </a>
          )}
        </div>
        {contextualFilter && activeFilter === contextualFilter && (
          <button
            onClick={() => setActiveFilter("all")}
            className="hidden rounded border border-indigo-500/50 bg-indigo-500/10 px-2 py-1 text-xs font-medium text-indigo-200 hover:bg-indigo-500/20 sm:inline-flex"
          >
            {t("myDecks.showAllDecks")}
          </button>
        )}
        <div className="flex w-full items-center justify-end gap-1 sm:ml-auto sm:w-auto">
          <MenuSelect
            ariaLabel={t("myDecks.sortName")}
            label={sortMenuLabel}
            selectedValue={activeSort}
            items={sortMenuItems}
            menuLayout="dropdown"
            onSelect={(value) => {
              const next = value as DeckSort;
              setActiveSort(next);
              setSortAsc(next === "alpha");
            }}
            wrapperClassName="min-w-0"
            className="min-h-[30px] rounded bg-black/30 px-2 py-1 text-xs text-slate-300 ring-1 ring-white/10 focus-visible:ring-white/20"
          />
          <button
            onClick={() => setSortAsc((prev) => !prev)}
            className="rounded p-1 text-slate-400 ring-1 ring-white/10 transition-colors hover:bg-white/5 hover:text-white"
            title={sortAsc ? t("myDecks.ascending") : t("myDecks.descending")}
          >
            <svg
              xmlns="http://www.w3.org/2000/svg"
              viewBox="0 0 16 16"
              fill="currentColor"
              className={`h-3.5 w-3.5 transition-transform duration-150 ${sortAsc ? "" : "rotate-180"}`}
            >
              <path fillRule="evenodd" d="M8 3.5a.5.5 0 0 1 .354.146l4 4a.5.5 0 0 1-.708.708L8 4.707 4.354 8.354a.5.5 0 1 1-.708-.708l4-4A.5.5 0 0 1 8 3.5ZM3.5 10a.5.5 0 0 1 .5-.5h8a.5.5 0 0 1 0 1H4a.5.5 0 0 1-.5-.5Z" clipRule="evenodd" />
            </svg>
          </button>
        </div>
        </div>
        )}

        {mode === "select" && (
          <div className="flex w-full min-w-0 flex-col gap-2 sm:w-auto sm:flex-row sm:items-center">
            <MenuSelect
              ariaLabel={t("myDecks.sourceFilterLabel")}
              label={selectSourceMenuLabel}
              selectedValue={selectSourceFilter}
              items={selectSourceMenuItems}
              menuLayout="dropdown"
              onSelect={(value) => setSelectSourceFilter(value as SelectDeckSourceFilter)}
              wrapperClassName="min-w-0 sm:w-36"
              className="min-h-[30px] rounded bg-black/30 px-2 py-1 text-xs text-slate-300 ring-1 ring-white/10 focus-visible:ring-white/20"
            />
            {(selectSourceFilter === "all" || selectSourceFilter === "precon") &&
              preconSetMenuItems.length > 1 && (
                <MenuSelect
                  ariaLabel={t("myDecks.preconSetFilterLabel")}
                  label={preconSetMenuLabel}
                  selectedValue={preconSetFilter}
                  items={preconSetMenuItems}
                  menuLayout="dropdown"
                  filterable
                  filterPlaceholder={t("myDecks.preconSetSearchPlaceholder")}
                  noMatchesLabel={t("myDecks.preconSetNoMatches")}
                  onSelect={setPreconSetFilter}
                  wrapperClassName="min-w-0 sm:w-32"
                  className="min-h-[30px] rounded bg-black/30 px-2 py-1 text-xs text-slate-300 ring-1 ring-white/10 focus-visible:ring-white/20"
                />
              )}
          </div>
        )}
      </div>

      {/* Format-filter banner: in select mode, when the caller pins a format
          (host pre-chosen format on host-setup, or the host's format on join),
          the deck list is filtered to only legal decks. Without this banner the
          filtering is silent — users see a shorter list with no explanation. */}
      {mode === "select" && selectedFormat && (
        <div className="flex w-full items-center justify-between gap-3 rounded-xl border border-indigo-400/25 bg-indigo-500/[0.08] px-4 py-2.5">
          <div className="flex items-center gap-2 text-sm">
            <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="currentColor" className="h-3.5 w-3.5 text-indigo-300">
              <path fillRule="evenodd" d="M2 4a1 1 0 0 1 1-1h10a1 1 0 0 1 .8 1.6L10 9.333V13a1 1 0 0 1-.553.894l-2 1A1 1 0 0 1 6 14V9.333L2.2 4.6A1 1 0 0 1 2 4Z" clipRule="evenodd" />
            </svg>
            <span className="text-indigo-100">
              {activeFilter === "all"
                ? <>{t("myDecks.banner.showingAllFor")} <span className="font-semibold">{selectedFormat}</span></>
                : <>{t("myDecks.banner.showingLegalIn")} <span className="font-semibold">{selectedFormat}</span></>}
            </span>
            <span className="text-xs text-indigo-300/70">
              {t("myDecks.banner.deckCount", { visible: visibleDeckCount, total: deckNames.length + preconDeckNames.length })}
            </span>
          </div>
          <button
            onClick={() => setActiveFilter((current) => (current === "all" ? (contextualFilter ?? "all") : "all"))}
            className="rounded border border-indigo-300/25 bg-indigo-400/10 px-2.5 py-1 text-xs font-medium text-indigo-100 transition-colors hover:bg-indigo-400/18"
          >
            {activeFilter === "all" ? t("myDecks.showLegalOnly") : t("myDecks.showAllDecks")}
          </button>
        </div>
      )}

      {showEvaluationStatus && (
        <div className="flex w-full items-center justify-between gap-3 rounded-xl border border-indigo-400/20 bg-indigo-500/10 px-4 py-3">
          <div className="flex items-center gap-2.5">
          <span className="inline-block h-2.5 w-2.5 animate-pulse rounded-full bg-indigo-400" />
            <span className="text-sm font-medium text-indigo-200">
              {compatibilityStatus
                ?? (isScanningUserDecks
                ? t("myDecks.status.checkingSelected")
                : coverageStatus
                  ? t("myDecks.status.loadingCoverage", { deck: coverageStatus.deckName })
                  : t("myDecks.status.evaluatingVisible"))}
            </span>
          </div>
          {isScanningUserDecks && (
            <span className="text-xs tabular-nums text-indigo-300/75">
              {userDeckScanCompleted}/{userDeckScanTotal}
            </span>
          )}
          {!isScanningUserDecks && isScanningCoverage && (
            <span className="text-xs tabular-nums text-indigo-300/75">
              {t("myDecks.status.remaining", { count: coverageScanTotal })}
            </span>
          )}
        </div>
      )}

      {compatibilityError && (
        <div className="w-full rounded-lg border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-xs text-amber-200">
          {t("myDecks.compatibilityError", { error: compatibilityError })}
        </div>
      )}

      <div className="flex w-full flex-col gap-6">
        {/* Quick actions: import/precon entry points + folder controls. */}
        <div className="flex flex-col gap-3">
          {mode === "manage" && visibleDeckCount > 0 && (
            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                onClick={handleCreateFolder}
                className={menuButtonClass({ tone: "neutral", size: "sm" })}
              >
                {t("folder.newFolder")}
              </button>
              {renderedSectionIds.length > 0 && (
                <>
                  <button
                    type="button"
                    onClick={() => setCollapsedFolderIds(renderedSectionIds)}
                    className="rounded px-2 py-1 text-xs text-slate-400 ring-1 ring-white/10 transition-colors hover:bg-white/5 hover:text-white"
                  >
                    {t("myDecks.collapseAll")}
                  </button>
                  <button
                    type="button"
                    onClick={() => setCollapsedFolderIds([])}
                    className="rounded px-2 py-1 text-xs text-slate-400 ring-1 ring-white/10 transition-colors hover:bg-white/5 hover:text-white"
                  >
                    {t("myDecks.expandAll")}
                  </button>
                </>
              )}
            </div>
          )}
          {deckSelectionGrid}
          {randomPoolControls}
        </div>
        {visibleDeckCount === 0 ? (
          <div className="flex w-full flex-col items-center justify-center gap-4 rounded-[20px] border border-dashed border-white/10 bg-black/12 px-6 py-12 text-center">
            <div className="text-lg font-medium text-white">{t("myDecks.empty.title")}</div>
            <div className="max-w-md text-sm leading-6 text-slate-400">
              {mode === "select"
                ? t("myDecks.empty.selectHint")
                : t("myDecks.empty.manageHint")}
            </div>
            {mode === "manage" && (
              <button
                onClick={() => setActiveFilter("all")}
                className={menuButtonClass({ tone: "neutral", size: "sm" })}
              >
                {t("myDecks.showAllDecksButton")}
              </button>
            )}
          </div>
        ) : (
          <>
          {/* User decks: a flat grid until the user creates a folder or stars a
              deck, then collapsible Starred / folder / Unfiled sections. */}
          {!hasUserOrganization ? (
            userDecks.length > 0 && (
              <div className={DECK_GRID_CLASS}>{userDecks.map(renderUserDeckTile)}</div>
            )
          ) : (
            <>
              {groupedUserDecks.starred.length > 0 && (
                <DeckSection
                  title={t("myDecks.sectionStarred")}
                  count={groupedUserDecks.starred.length}
                  icon={<SectionStarIcon />}
                  collapsed={isSectionCollapsed(STARRED_SECTION_ID, groupedUserDecks.starred)}
                  onToggleCollapsed={() => handleToggleSection(STARRED_SECTION_ID)}
                >
                  <div className={DECK_GRID_CLASS}>
                    {groupedUserDecks.starred.map(renderUserDeckTile)}
                  </div>
                </DeckSection>
              )}
              {groupedUserDecks.folders.map(({ folder, decks }) => (
                <DeckSection
                  key={folder.id}
                  title={folder.name}
                  count={decks.length}
                  collapsed={isSectionCollapsed(folder.id, decks)}
                  onToggleCollapsed={() => handleToggleSection(folder.id)}
                  emptyHint={t("folder.emptyHint")}
                  headerAction={
                    <FolderActionsMenu
                      onRename={() => handleRenameFolder(folder.id, folder.name)}
                      onDelete={() => handleDeleteFolder(folder.id, folder.name)}
                    />
                  }
                >
                  <div className={DECK_GRID_CLASS}>{decks.map(renderUserDeckTile)}</div>
                </DeckSection>
              ))}
              <DeckSection
                title={t("myDecks.sectionUnfiled")}
                count={groupedUserDecks.unfiled.length}
                collapsed={isSectionCollapsed(UNFILED_SECTION_ID, groupedUserDecks.unfiled)}
                onToggleCollapsed={() => handleToggleSection(UNFILED_SECTION_ID)}
                emptyHint={t("folder.unfiledEmptyHint")}
              >
                <div className={DECK_GRID_CLASS}>
                  {groupedUserDecks.unfiled.map(renderUserDeckTile)}
                </div>
              </DeckSection>
            </>
          )}

          {/* Starter decks — an immutable system folder. */}
          {bundledDecks.length > 0 && (
            <DeckSection
              title={t("myDecks.sectionStarterDecks")}
              count={bundledDecks.length}
              icon={<SectionLockIcon />}
              collapsed={isSectionCollapsed(STARTER_SECTION_ID, bundledDecks)}
              onToggleCollapsed={() => handleToggleSection(STARTER_SECTION_ID)}
              headerAction={
                <button
                  onClick={() => setShowFeedManager(true)}
                  className="text-[11px] text-slate-500 transition-colors hover:text-slate-300"
                >
                  {t("myDecks.manageFeeds")}
                </button>
              }
            >
              <div className={DECK_GRID_CLASS}>
                {bundledDecks.map((deckName) => (
                  <SavedDeckTile
                    key={deckName}
                    deckName={deckName}
                    isActive={deckName === activeDeckName}
                    compatibility={compatibilities[deckName]}
                    onTileClick={handleTileClick}
                    onEditDeck={onEditDeck}
                    onDeleteDeck={handleDeleteDeck}
                    preconCandidate={legalPreconByName.get(deckName)}
                    catalogCandidate={deckCandidatesByName.get(deckName)}
                  />
                ))}
              </div>
            </DeckSection>
          )}

          {/* Legal precons — an immutable system folder. */}
          {preconDeckNames.length > 0 && (
            <DeckSection
              title={t("myDecks.sectionLegalPrecons")}
              count={preconDeckNames.length}
              icon={<SectionLockIcon />}
              collapsed={isSectionCollapsed(PRECON_SECTION_ID, displayedPreconDeckNames)}
              onToggleCollapsed={() => handleToggleSection(PRECON_SECTION_ID)}
              headerAction={
                <button
                  onClick={() => setShowPrecon(true)}
                  className="text-[11px] text-slate-500 transition-colors hover:text-slate-300"
                >
                  {t("myDecks.browseAll")}
                </button>
              }
            >
              <div className={DECK_GRID_CLASS}>
                {displayedPreconDeckNames.map((deckName) => (
                  <SavedDeckTile
                    key={deckName}
                    deckName={deckName}
                    isActive={deckName === activeDeckName}
                    compatibility={compatibilities[deckName]}
                    onTileClick={handleTileClick}
                    onEditDeck={onEditDeck}
                    onDeleteDeck={handleDeleteDeck}
                    preconCandidate={legalPreconByName.get(deckName)}
                  />
                ))}
              </div>
              {displayedPreconDeckNames.length < preconDeckNames.length && (
                <div className="mt-4 flex justify-center">
                  <button
                    type="button"
                    onClick={() => setPreconDisplayCount((count) => count + PRECON_PAGE_SIZE)}
                    className={menuButtonClass({ tone: "neutral", size: "sm" })}
                  >
                    {t("myDecks.loadMore")}
                  </button>
                </div>
              )}
            </DeckSection>
          )}
          </>
        )}
      </div>
      {gridAttributions.map((attribution) => (
        <FeedAttribution key={attribution.url} attribution={attribution} />
      ))}
      </>)}

      {activeTab === "subscriptions" && mode === "manage" && (
        <SubscriptionsView
          activeDeckName={activeDeckName}
          compatibilities={compatibilities}
          onTileClick={handleTileClick}
          onAdopt={handleAdoptDeck}
        />
      )}

      {mode === "select" && onConfirmSelection && (
        <div className="sticky bottom-3 z-10 w-full">
          <div className="flex items-center justify-between gap-4 rounded-[20px] border border-white/10 bg-[#0a0f1b]/90 px-4 py-3 shadow-[0_18px_40px_rgba(0,0,0,0.28)] backdrop-blur-md">
            <div className="min-w-0">
              <div className="text-xs text-slate-500">{t("myDecks.selectedDeck")}</div>
              <div className="truncate text-sm font-medium text-white">
                {selectedDeckLabel ?? t("myDecks.chooseDeckToContinue")}
              </div>
            </div>
          {confirmAction ?? (
            <button
              onClick={onConfirmSelection}
              disabled={noDeckSelected}
              className={menuButtonClass({ tone: "indigo", size: "sm", disabled: noDeckSelected })}
            >
              {confirmLabel}
            </button>
          )}
        </div>
      </div>
      )}

      <ImportDeckModal
        open={showImport}
        onClose={() => setShowImport(false)}
        onImported={handleImported}
      />
      {/* A fresh mount seeds the prefill, including a `start=now` fallback that arrives after the first render
          and a later link that replaces an open one. */}
      {importLink && (
        <ImportDeckModal
          key={importLink.id}
          open
          initialText={importLink.text}
          initialError={importLink.error}
          launchRequest={importLink.launchRequest ?? undefined}
          onClose={() => onImportLinkClose?.()}
          onImported={handleImported}
        />
      )}
      <PreconDeckModal
        open={showPrecon}
        onClose={() => setShowPrecon(false)}
        onImported={(name, session) => handleImported(name, listSavedDeckNames(), session)}
      />
      <FeedManagerModal
        open={showFeedManager}
        onClose={handleFeedManagerClose}
      />
      <ConfirmDialog
        open={folderPendingDelete !== null}
        title={t("folder.delete")}
        message={t("folder.deleteConfirm", { name: folderPendingDelete?.name ?? "" })}
        confirmLabel={t("folder.delete")}
        onConfirm={confirmDeleteFolder}
        onCancel={cancelDeleteFolder}
        tone="danger"
      />
      <TextPromptDialog
        open={folderPrompt != null}
        title={
          folderPrompt?.kind === "rename"
            ? t("folder.rename")
            : t("folder.newFolder")
        }
        label={
          folderPrompt?.kind === "rename"
            ? t("folder.renamePrompt")
            : t("folder.newFolderPrompt")
        }
        initialValue={
          folderPrompt?.kind === "rename" ? folderPrompt.currentName : ""
        }
        confirmLabel={
          folderPrompt?.kind === "rename"
            ? t("common:actions.save")
            : t("folder.createButton")
        }
        maxLength={MAX_FOLDER_NAME_LENGTH}
        onConfirm={handleFolderPromptConfirm}
        onCancel={handleFolderPromptCancel}
      />
    </Wrapper>
  );
}

interface SubscriptionsViewProps {
  activeDeckName: string | null;
  compatibilities: Record<string, DeckCompatibilityResult>;
  onTileClick: (deckName: string) => void;
  onAdopt: (deckName: string) => void;
}

function SubscriptionsView({
  activeDeckName,
  compatibilities,
  onTileClick,
  onAdopt,
}: SubscriptionsViewProps) {
  const { t } = useTranslation("menu");
  const subs = listSubscriptions();
  const feedCache = useFeedCacheSnapshot();

  if (subs.length === 0) {
    return (
      <div className="flex w-full flex-col items-center justify-center gap-4 rounded-[20px] border border-dashed border-white/10 bg-black/12 px-6 py-12 text-center">
        <div className="text-lg font-medium text-white">{t("subscriptions.emptyTitle")}</div>
        <div className="max-w-md text-sm leading-6 text-slate-400">
          {t("subscriptions.emptyDescription")}
        </div>
      </div>
    );
  }

  return (
    <div className="flex w-full flex-col gap-6">
      {subs.map((sub) => {
        const feed = feedCache[sub.sourceId] ?? null;
        const feedDecks = feed?.decks ?? [];
        const deckCount = feedDecks.length;
        const lastRefreshed = new Date(sub.lastRefreshedAt).toLocaleDateString();
        const attribution = FEED_REGISTRY.find((source) => source.id === sub.sourceId)?.attribution;

        return (
          <div key={sub.sourceId}>
            <div className="mb-3 flex items-center justify-between">
              <div>
                <h3 className="text-sm font-semibold text-white">
                  {feed?.icon && (
                    <span className="mr-2 inline-flex h-5 w-5 items-center justify-center rounded bg-white/10 text-[10px] font-bold">
                      {feed.icon}
                    </span>
                  )}
                  {feed?.name ?? sub.sourceId}
                </h3>
                <p className="mt-0.5 text-xs text-slate-500">
                  {feed?.description} {t("subscriptions.feedMeta", { count: deckCount, date: lastRefreshed })}
                  {sub.error && <span className="ml-2 text-red-400">{t("subscriptions.error", { error: sub.error })}</span>}
                </p>
                {attribution && <FeedAttribution attribution={attribution} />}
              </div>
            </div>
            <div className="grid w-full gap-4 grid-cols-[repeat(auto-fill,minmax(15rem,1fr))]">
              {[...feedDecks].sort((a, b) => a.name.localeCompare(b.name)).map((deck) => (
                <FeedDeckTile
                  key={deck.name}
                  deck={deck}
                  isActive={deck.name === activeDeckName}
                  compatibility={compatibilities[deck.name]}
                  onTileClick={onTileClick}
                  onAdopt={onAdopt}
                />
              ))}
            </div>
          </div>
        );
      })}
    </div>
  );
}

interface AddDeckTileProps {
  label: string;
  icon: ReactNode;
  onClick: () => void;
  disabled?: boolean;
  active?: boolean;
}

/** Shared call-to-action tile used for "Import Deck" and "Preconstructed" in
 * the deck grid. Keeps the two entry points visually identical so the only
 * thing that differs is the icon + label. */
function AddDeckTile({ label, icon, onClick, disabled = false, active = false }: AddDeckTileProps) {
  return (
    <button
      onClick={onClick}
      disabled={disabled}
      className={`group relative flex h-full min-h-[11rem] flex-col items-center justify-center gap-2 overflow-hidden rounded-xl border border-dashed transition ${
        disabled
          ? "cursor-not-allowed opacity-50"
          : active
            ? "border-indigo-300/70 bg-indigo-500/10 ring-2 ring-indigo-300/45"
            : "border-white/12 hover:bg-white/5 hover:border-white/25"
      }`}
    >
      <svg
        xmlns="http://www.w3.org/2000/svg"
        viewBox="0 0 20 20"
        fill="currentColor"
        className={`h-8 w-8 transition-colors ${active ? "text-indigo-200" : "text-gray-500"} ${disabled || active ? "" : "group-hover:text-gray-300"}`}
      >
        {icon}
      </svg>
      <span className={`text-xs font-medium transition-colors ${active ? "text-indigo-100" : "text-gray-500"} ${disabled || active ? "" : "group-hover:text-gray-300"}`}>
        {label}
      </span>
    </button>
  );
}

function SectionStarIcon() {
  return (
    <svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true" className="h-3.5 w-3.5 shrink-0 text-amber-300">
      <path d="M8 1.5l1.9 3.85 4.25.62-3.07 3 .72 4.23L8 11.2l-3.8 2 .72-4.23-3.07-3 4.25-.62L8 1.5Z" />
    </svg>
  );
}

function SectionLockIcon() {
  return (
    <svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true" className="h-3.5 w-3.5 shrink-0 text-slate-500">
      <path fillRule="evenodd" d="M4.5 7V5.5a3.5 3.5 0 1 1 7 0V7h.25A1.25 1.25 0 0 1 13 8.25v4.5A1.25 1.25 0 0 1 11.75 14h-7.5A1.25 1.25 0 0 1 3 12.75v-4.5A1.25 1.25 0 0 1 4.25 7H4.5Zm1.5-1.5a2 2 0 1 1 4 0V7H6V5.5Z" clipRule="evenodd" />
    </svg>
  );
}
