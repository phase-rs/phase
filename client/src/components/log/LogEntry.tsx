import type { ParseKeys } from "i18next";
import { memo } from "react";
import { useTranslation } from "react-i18next";

import type {
  GameLogEntry,
  LogCategory,
  LogSegment,
  ObjectId,
  PlayerId,
} from "../../adapter/types.ts";
import { useClickPointerType } from "../../hooks/useClickPointerType.ts";
import { getSeatColor } from "../../hooks/useSeatColor.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { assertNever } from "../../utils/assertNever.ts";
import { importanceClass, logPresentation, toneClass } from "../../viewmodel/logFormatting.ts";
import { shownPlayerName } from "../../viewmodel/playerNames.ts";
import { RichLabel } from "../mana/RichLabel.tsx";
import { LogArt } from "./LogArt.tsx";

/** What a screen reader says for a mana symbol; the sentence supplies "mana". */
const MANA_WORD_KEYS = {
  "{W}": "log.manaWhite",
  "{U}": "log.manaBlue",
  "{B}": "log.manaBlack",
  "{R}": "log.manaRed",
  "{G}": "log.manaGreen",
  "{C}": "log.manaColorless",
} as const satisfies Record<string, ParseKeys<"game">>;

const CATEGORY_GLYPHS: Record<LogCategory, string> = {
  Game: "◆",
  Turn: "◷",
  Stack: "↑",
  Combat: "⚔",
  Zone: "↔",
  Life: "♥",
  Mana: "✦",
  State: "◈",
  Token: "◉",
  Trigger: "⚡",
  Special: "★",
  Destroy: "×",
  Debug: "◌",
};

type InspectLogCard = (objectId: ObjectId, fallbackCardName: string, owner: string, pointerType?: string) => void;

function LogCardButton({ card: { object_id, name }, inspect, owner }: {
  card: Extract<LogSegment, { type: "CardName" }>["value"];
  inspect: InspectLogCard;
  owner: string;
}) {
  const click = useClickPointerType();
  const { t } = useTranslation("game");
  return (
    <button
      {...click.handlers}
      type="button"
      data-segment="CardName"
      data-log-preview-owner={owner}
      // A face-down card prints no name, so the button needs one of its own.
      aria-label={name ? undefined : t("card.faceDownName")}
      onClick={(event) => inspect(object_id, name, owner, click.takePointerType(event))}
      className="-my-3 inline-flex min-h-11 min-w-11 items-center justify-center rounded-sm align-middle font-bold text-white underline-offset-2 transition hover:underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-300"
    >
      {/* Names on neighbouring lines have overlapping tap areas: a name itself lies over all of them. */}
      <span className="relative z-10">{name}</span>
    </button>
  );
}

interface LogEntryProps {
  entry: GameLogEntry;
  surface?: "log" | "resolution";
  /** First displayed event in a joined row; appending duplicates doesn't replace its owner. */
  rowSeq?: number;
  categoryLabel?: string;
  showCategoryLabel?: boolean;
  /** The log's latest row, lit so the eye finds what just happened. */
  newest?: boolean;
  /** How many identical rows this one stands for. */
  count?: number;
  onInspectObjectSticky?: InspectLogCard;
}

function LogMana({ symbol }: { symbol: string }) {
  const { t } = useTranslation("game");
  const wordKey = MANA_WORD_KEYS[symbol as keyof typeof MANA_WORD_KEYS];
  return (
    <span data-segment="Mana" role="img" aria-label={wordKey ? t(wordKey) : symbol}>
      <span aria-hidden="true">
        <RichLabel text={symbol} size="xs" />
      </span>
    </span>
  );
}

function renderSegment(
  segment: LogSegment,
  index: number,
  seatOrder: PlayerId[] | undefined,
  boardNames: ReadonlyMap<number, string>,
  resolution: boolean,
  ownerPrefix: string,
  onInspectObjectSticky?: InspectLogCard,
) {
  switch (segment.type) {
    case "Text":
      return <span key={index}>{segment.value}</span>;
    case "CardName":
      return onInspectObjectSticky ? (
        <LogCardButton
          key={index}
          card={segment.value}
          inspect={onInspectObjectSticky}
          owner={`${ownerPrefix}${index}:${segment.value.object_id}:${segment.value.name}`}
        />
      ) : (
        <span key={index} data-segment="CardName" className={resolution ? "font-bold text-yellow-200" : "font-bold text-white"}>
          {segment.value.name}
        </span>
      );
    case "PlayerName":
      return (
        <span
          key={index}
          data-segment="PlayerName"
          className="font-bold"
          style={{ color: getSeatColor(segment.value.player_id, seatOrder) }}
        >
          {resolution ? segment.value.name : shownPlayerName(boardNames, segment.value)}
        </span>
      );
    case "Number":
      return (
        <span
          key={index}
          data-segment="Number"
          className={resolution
            ? "mx-0.5 inline-flex min-w-5 items-center justify-center rounded bg-white/10 px-1 py-px font-bold leading-none tabular-nums text-white ring-1 ring-inset ring-white/20"
            : "font-bold tabular-nums text-white"}
        >
          {segment.value}
        </span>
      );
    case "Zone":
      return (
        <span key={index} data-segment="Zone" className={resolution
          ? "mx-0.5 inline-flex items-center rounded bg-sky-950/70 px-1.5 py-px text-[0.8em] font-semibold uppercase tracking-wide text-sky-200 ring-1 ring-inset ring-sky-700/50"
          : undefined}>
          {segment.value}
        </span>
      );
    case "Keyword":
      return (
        <span key={index} data-segment="Keyword" className={resolution
          ? "mx-0.5 inline-flex items-center rounded bg-violet-950/70 px-1.5 py-px text-[0.8em] font-semibold text-violet-200 ring-1 ring-inset ring-violet-700/50"
          : "font-semibold"}>
          {segment.value}
        </span>
      );
    case "Mana":
      return resolution ? (
        <span key={index} data-segment="Mana" className="mx-0.5 inline-flex items-center rounded-full bg-amber-950/70 px-1.5 py-px text-[0.8em] font-bold text-amber-100 ring-1 ring-inset ring-amber-600/50">
          {segment.value}
        </span>
      ) : <LogMana key={index} symbol={segment.value} />;
    default:
      // Exhaustive over LogSegment — a new engine segment type fails to compile
      // here instead of silently rendering nothing.
      return assertNever(segment);
  }
}

// Memoized: the log panel re-renders on every search keystroke, filter toggle,
// and verbosity change. Entry objects are stable references (append-only log,
// preserved through the filter pipeline) and onInspectObjectSticky is a stable
// store action, so memo lets unchanged rows skip re-rendering on those panel updates.
export const LogEntry = memo(function LogEntry({
  entry,
  surface = "log",
  rowSeq = entry.seq,
  categoryLabel,
  showCategoryLabel = false,
  newest = false,
  count = 1,
  onInspectObjectSticky,
}: LogEntryProps) {
  const { t } = useTranslation("game");
  const presentation = logPresentation(entry);
  const resolution = surface === "resolution";
  const seatOrder = useGameStore((s) => s.gameState?.seat_order);
  const boardNames = useMultiplayerStore((s) => s.playerNames);
  // The row's first card and no other: a nameless one keeps the grey tile rather than borrow
  // a later card's art. None for a row hidden from players.
  const card = resolution || presentation.visibility === "HiddenInformation"
    ? undefined
    : entry.segments.find((segment) => segment.type === "CardName");
  // Paint containment clips the part of a card button's tap area outside the row.
  const hasCardButton = onInspectObjectSticky && (card !== undefined || entry.segments.some((segment) => segment.type === "CardName"));
  const ownerPrefix = hasCardButton ? `log:${entry.game_number ?? 1}:${rowSeq}:` : "";
  const offscreen = hasCardButton ? "" : "[contain-intrinsic-size:auto_3rem] [content-visibility:auto] [@container_game-log_(height<260px)]:[contain-intrinsic-size:auto_2rem]";
  const rowClass = resolution
    ? `gap-2 border-b border-l-2 border-b-gray-800/70 px-2.5 py-2 ${toneClass(presentation.tone)}`
    : `gap-3 px-1.5 py-1.5 [@container_game-log_(height<260px)]:py-1 ${offscreen} ${newest ? "rounded-md bg-white/[0.07]" : ""}`;

  return (
    <div
      role={resolution ? undefined : "listitem"}
      data-category={entry.category}
      data-importance={presentation.importance}
      data-tone={presentation.tone}
      data-newest={newest || undefined}
      className={`flex text-sm leading-5 break-words ${rowClass} ${importanceClass(presentation.importance)}`}
    >
      {resolution ? (
        <span
          aria-hidden="true"
          className="mt-0.5 inline-flex h-5 w-5 shrink-0 items-center justify-center rounded bg-black/25 text-[10px] font-bold text-gray-300 ring-1 ring-inset ring-white/10"
        >
          {CATEGORY_GLYPHS[entry.category]}
        </span>
      ) : card?.type === "CardName" && (
        <LogArt name={card.value.name} token={entry.token_image_ref} />
      )}
      <span className={resolution ? "min-w-0 flex-1" : "min-w-0 flex-1 self-center"}>
        {showCategoryLabel && categoryLabel ? (
          <span className="mr-1.5 inline-flex rounded bg-black/25 px-1.5 py-px text-[9px] font-bold uppercase tracking-wider text-gray-400 ring-1 ring-inset ring-white/10">
            {categoryLabel}
          </span>
        ) : categoryLabel ? (
          <span className="sr-only">{`${categoryLabel}: `}</span>
        ) : null}
        {entry.segments.map((segment, index) =>
          renderSegment(segment, index, seatOrder, boardNames, resolution, ownerPrefix, onInspectObjectSticky),
        )}
        {count > 1 && (
          <>
            {" "}
            <span aria-hidden="true" data-log-count="" className="rounded bg-white/10 px-1.5 text-xs font-bold tabular-nums text-white">×{count}</span>
            <span className="sr-only">{t("log.times", { times: count })}</span>
          </>
        )}
      </span>
    </div>
  );
});
