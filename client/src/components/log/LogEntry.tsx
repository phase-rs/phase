import type { ParseKeys } from "i18next";
import { memo, useId } from "react";
import { useTranslation } from "react-i18next";

import type {
  GameLogEntry,
  LogSegment,
  ObjectId,
  PlayerId,
} from "../../adapter/types.ts";
import { useClickPointerType } from "../../hooks/useClickPointerType.ts";
import { getSeatColor } from "../../hooks/useSeatColor.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { assertNever } from "../../utils/assertNever.ts";
import { importanceClass, logPresentation } from "../../viewmodel/logFormatting.ts";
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

type InspectLogCard = (objectId: ObjectId, fallbackCardName: string, owner: string, pointerType?: string) => void;

function LogCardButton({ card: { object_id, name }, inspect }: {
  card: Extract<LogSegment, { type: "CardName" }>["value"];
  inspect: InspectLogCard;
}) {
  const click = useClickPointerType();
  const owner = useId();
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
  onInspectObjectSticky?: InspectLogCard,
) {
  switch (segment.type) {
    case "Text":
      return <span key={index}>{segment.value}</span>;
    case "CardName":
      return onInspectObjectSticky ? (
        <LogCardButton key={index} card={segment.value} inspect={onInspectObjectSticky} />
      ) : (
        <span key={index} data-segment="CardName" className="font-bold text-white">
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
          {shownPlayerName(boardNames, segment.value)}
        </span>
      );
    case "Number":
      return (
        <span
          key={index}
          data-segment="Number"
          className="font-bold tabular-nums text-white"
        >
          {segment.value}
        </span>
      );
    case "Zone":
      return <span key={index} data-segment="Zone">{segment.value}</span>;
    case "Keyword":
      return (
        <span key={index} data-segment="Keyword" className="font-semibold">
          {segment.value}
        </span>
      );
    case "Mana":
      return <LogMana key={index} symbol={segment.value} />;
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
  categoryLabel,
  showCategoryLabel = false,
  newest = false,
  count = 1,
  onInspectObjectSticky,
}: LogEntryProps) {
  const { t } = useTranslation("game");
  const presentation = logPresentation(entry);
  const seatOrder = useGameStore((s) => s.gameState?.seat_order);
  const boardNames = useMultiplayerStore((s) => s.playerNames);
  // The row's first card and no other: a nameless one keeps the grey tile rather than borrow
  // a later card's art. None for a row hidden from players.
  const card = presentation.visibility === "HiddenInformation"
    ? undefined
    : entry.segments.find((segment) => segment.type === "CardName");
  // Paint containment clips the part of a card button's tap area outside the row.
  const hasCardButton = onInspectObjectSticky && entry.segments.some((segment) => segment.type === "CardName");
  const offscreen = hasCardButton ? "" : "[contain-intrinsic-size:auto_3rem] [content-visibility:auto] [@container_game-log_(height<260px)]:[contain-intrinsic-size:auto_2rem]";

  return (
    <div
      role="listitem"
      data-category={entry.category}
      data-importance={presentation.importance}
      data-tone={presentation.tone}
      data-newest={newest || undefined}
      className={`flex gap-3 px-1.5 py-1.5 text-sm leading-5 break-words [@container_game-log_(height<260px)]:py-1 ${offscreen} ${newest ? "rounded-md bg-white/[0.07] " : ""}${
        card ? importanceClass(presentation.importance) : "text-gray-400"
      }`}
    >
      {card?.type === "CardName" && (
        <LogArt name={card.value.name} token={entry.token_image_ref} />
      )}
      <span className="min-w-0 flex-1 self-center">
        {showCategoryLabel && categoryLabel ? (
          <span className="mr-1.5 inline-flex rounded bg-black/25 px-1.5 py-px text-[9px] font-bold uppercase tracking-wider text-gray-400 ring-1 ring-inset ring-white/10">
            {categoryLabel}
          </span>
        ) : categoryLabel ? (
          <span className="sr-only">{`${categoryLabel}: `}</span>
        ) : null}
        {entry.segments.map((segment, index) =>
          renderSegment(segment, index, seatOrder, boardNames, onInspectObjectSticky),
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
