import { useCallback, useMemo, useState } from "react";
import { useSearchParams } from "react-router";

import type { GameFormat } from "../adapter/types";
import { useAudioContext } from "../audio/useAudioContext";
import { HoverCardPreview } from "../components/card/HoverCardPreview";
import type { CardHoverInfo } from "../components/card/CardPreview";
import { DeckBuilder } from "../components/deck-builder/DeckBuilder";
import type { BrowserLegalityFilter, CardSearchFilters } from "../components/deck-builder/CardSearch";
import { DECK_CONSTRUCTION_FORMATS } from "../data/formatRegistry";
import { useAltToggle } from "../hooks/useAltToggle";

const DEFAULT_DECK_FORMAT: GameFormat = "Standard";
const EMPTY_SEARCH_FILTERS: Omit<CardSearchFilters, "browseFormat"> = {
  text: "",
  colors: [],
  type: "",
  cmcMax: undefined,
  sets: [],
};

function parseDeckFormat(value: string | null): GameFormat {
  if (!value) return DEFAULT_DECK_FORMAT;
  const match = DECK_CONSTRUCTION_FORMATS.find(
    (m) => m.format.toLowerCase() === value.toLowerCase(),
  );
  return match?.format ?? DEFAULT_DECK_FORMAT;
}

function parseBrowseFormat(value: string | null, deckFormat: GameFormat): BrowserLegalityFilter {
  if (value == null || value === "") return deckFormat;
  if (value.toLowerCase() === "all") return "all";
  const match = DECK_CONSTRUCTION_FORMATS.find(
    (m) => m.format.toLowerCase() === value.toLowerCase(),
  );
  return match?.format ?? deckFormat;
}

/**
 * F3: whether the raw `browseFormat` query param is an explicit pin. Only
 * `"all"` and real deck-construction formats pin; anything else (including an
 * invalid value that `parseBrowseFormat` falls back to the deck format) is
 * fallback state, so a deck-format switch drops it instead of promoting the
 * fallback into a pin.
 */
function isPinnedBrowseParam(value: string | null): boolean {
  if (value == null || value === "") return false;
  if (value.toLowerCase() === "all") return true;
  return DECK_CONSTRUCTION_FORMATS.some(
    (m) => m.format.toLowerCase() === value.toLowerCase(),
  );
}

function parseSearchFilters(searchParams: URLSearchParams, deckFormat: GameFormat): CardSearchFilters {
  const cmcRaw = searchParams.get("cmcMax");
  const cmcMax = cmcRaw ? Number.parseInt(cmcRaw, 10) : undefined;

  return {
    text: searchParams.get("q") ?? "",
    colors: (searchParams.get("colors") ?? "")
      .split(",")
      .map((color) => color.trim())
      .filter(Boolean),
    type: searchParams.get("type") ?? "",
    cmcMax: Number.isFinite(cmcMax) ? cmcMax : undefined,
    sets: (searchParams.get("sets") ?? "")
      .split(",")
      .map((setCode) => setCode.trim().toUpperCase())
      .filter(Boolean),
    browseFormat: parseBrowseFormat(searchParams.get("browseFormat"), deckFormat),
  };
}

export function DeckBuilderPage() {
  useAudioContext("deck_builder");
  useAltToggle();
  const [searchParams, setSearchParams] = useSearchParams();
  const [hoveredCard, setHoveredCard] = useState<CardHoverInfo | null>(null);
  const format = parseDeckFormat(searchParams.get("format"));
  const initialDeckName = searchParams.get("create") === "1"
    ? null
    : searchParams.get("deck");
  const searchFilters = useMemo(
    () => parseSearchFilters(searchParams, format),
    [searchParams, format],
  );

  const backPath = useMemo(() => {
    const returnTo = searchParams.get("returnTo");
    if (!returnTo) return "/";
    if (!returnTo.startsWith("/") || returnTo.startsWith("//")) return "/";
    return returnTo;
  }, [searchParams]);

  const updateSearchParams = useCallback((next: {
    format?: GameFormat;
    searchFilters?: CardSearchFilters;
    clearBrowseFormat?: boolean;
    /**
     * F3: the explicit browse-format menu pins even the current deck format —
     * selecting Commander while editing Commander must survive a later switch
     * to Modern. Non-menu updates never pin: following stays following.
     */
    pinBrowseFormat?: boolean;
  }) => {
    const params = new URLSearchParams(searchParams);
    const nextFormat = next.format ?? format;
    const browseFollowsDeck = !isPinnedBrowseParam(searchParams.get("browseFormat"));
    const nextSearchFilters = next.searchFilters
      ?? (browseFollowsDeck ? { ...searchFilters, browseFormat: nextFormat } : searchFilters);

    if (nextFormat === DEFAULT_DECK_FORMAT) params.delete("format");
    else params.set("format", nextFormat.toLowerCase());

    if (nextSearchFilters.text) params.set("q", nextSearchFilters.text);
    else params.delete("q");

    if (nextSearchFilters.colors.length > 0) params.set("colors", nextSearchFilters.colors.join(","));
    else params.delete("colors");

    if (nextSearchFilters.type) params.set("type", nextSearchFilters.type);
    else params.delete("type");

    if (nextSearchFilters.cmcMax !== undefined) params.set("cmcMax", String(nextSearchFilters.cmcMax));
    else params.delete("cmcMax");

    if (nextSearchFilters.sets.length > 0) params.set("sets", nextSearchFilters.sets.join(","));
    else params.delete("sets");

    if (next.clearBrowseFormat || (!next.pinBrowseFormat && browseFollowsDeck && nextSearchFilters.browseFormat === nextFormat)) {
      params.delete("browseFormat");
    } else {
      params.set("browseFormat", nextSearchFilters.browseFormat.toLowerCase());
    }

    setSearchParams(params, { replace: true });
  }, [format, searchFilters, searchParams, setSearchParams]);

  const handleFormatChange = useCallback((nextFormat: GameFormat) => {
    updateSearchParams({ format: nextFormat });
  }, [updateSearchParams]);

  const handleSearchFiltersChange = useCallback((nextSearchFilters: CardSearchFilters) => {
    // Plain filter edits follow the active deck: never pin here, so typing or
    // picking colors while following cannot freeze the browse format.
    updateSearchParams({ searchFilters: nextSearchFilters });
  }, [updateSearchParams]);

  const handleBrowseFormatChange = useCallback((nextSearchFilters: CardSearchFilters) => {
    // F3/F4: only the explicit browse-format menu pins — including when it
    // selects the current deck format — so a later deck-format switch keeps
    // the explicit selection.
    updateSearchParams({ searchFilters: nextSearchFilters, pinBrowseFormat: true });
  }, [updateSearchParams]);

  const handleResetSearch = useCallback(() => {
    updateSearchParams({
      searchFilters: { ...EMPTY_SEARCH_FILTERS, browseFormat: format },
      clearBrowseFormat: true,
    });
  }, [format, updateSearchParams]);

  const handleLegalize = useCallback(() => {
    // Legal follows the active deck: clear the pinned browseFormat param so
    // later deck-format changes keep following instead of sticking to the old
    // format. The explicit browse-format menu keeps pinning via
    // handleBrowseFormatChange.
    updateSearchParams({
      searchFilters: { ...searchFilters, browseFormat: format },
      clearBrowseFormat: true,
    });
  }, [format, searchFilters, updateSearchParams]);

  return (
    <div className="menu-scene deck-builder-shell flex flex-col overflow-hidden">
      <DeckBuilder
        onCardHover={setHoveredCard}
        format={format}
        onFormatChange={handleFormatChange}
        initialDeckName={initialDeckName}
        backPath={backPath}
        searchFilters={searchFilters}
        onSearchFiltersChange={handleSearchFiltersChange}
        onBrowseFormatChange={handleBrowseFormatChange}
        onResetSearch={handleResetSearch}
        onLegalize={handleLegalize}
      />
      <HoverCardPreview
        card={hoveredCard}
        onDismiss={useCallback(() => setHoveredCard(null), [])}
        mobileLayout="compact"
        forceDockSide
        dockPosition="middle-right"
      />
    </div>
  );
}
