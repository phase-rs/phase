import type { ParseKeys } from "i18next";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { motion } from "framer-motion";

import { CardTextboxPreview } from "./CardTextboxPreview.tsx";
import { ChoiceOverlay, ConfirmButton } from "./ChoiceOverlay.tsx";
import { useGameDispatch } from "../../hooks/useGameDispatch.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useSeatColor } from "../../hooks/useSeatColor.ts";
import { usePlayerId } from "../../hooks/usePlayerId.ts";
import { usePlayerAvatarImage } from "../../hooks/usePlayerAvatarImage.ts";
import { getCardNames } from "../../services/cardNames.ts";
import { searchNames } from "../../services/cardNameSearch.ts";
import {
  getPlayerDisplayName,
  useMultiplayerStore,
} from "../../stores/multiplayerStore.ts";
import type { FreeEntry, PlayerId, WaitingFor } from "../../adapter/types.ts";

type OptionChoice = Extract<
  WaitingFor,
  { type: "NamedChoice" | "OpponentGuess" }
>;

/** Maps a ChoiceType key to its `namedChoice.title.*` key. */
const CHOICE_TYPE_TITLE_KEYS: ReadonlyMap<string, ParseKeys<"game">> = new Map([
  ["CreatureType", "namedChoice.title.creatureType"],
  ["Color", "namedChoice.title.color"],
  ["OddOrEven", "namedChoice.title.oddOrEven"],
  ["BasicLandType", "namedChoice.title.basicLandType"],
  ["CardType", "namedChoice.title.cardType"],
  ["CardName", "namedChoice.title.cardName"],
  ["LandType", "namedChoice.title.landType"],
  ["Opponent", "namedChoice.title.opponent"],
  ["Player", "namedChoice.title.player"],
  ["TwoColors", "namedChoice.title.twoColors"],
  ["NumberRange", "namedChoice.title.numberRange"],
  ["Labeled", "namedChoice.title.labeled"],
  ["CardPredicate", "namedChoice.title.cardPredicate"],
  ["CardPredicateGuess", "namedChoice.title.cardPredicateGuess"],
  ["Keyword", "namedChoice.title.keyword"],
  ["CounterKind", "namedChoice.title.counterKind"],
]);

/** Extract the string key from a ChoiceType value.
 * Unit variants serialize as strings; data variants serialize as
 * { "NumberRange": { ... } } objects (externally-tagged serde enum). */
function getChoiceTypeKey(choiceType: string | Record<string, unknown>): string {
  if (typeof choiceType === "string") return choiceType;
  const key = Object.keys(choiceType)[0];
  return key ?? "Unknown";
}

const MAX_RESULTS = 10;

type SecretAgendaChoice = Extract<WaitingFor, { type: "SecretAgendaChoice" }>;

/** CR 702.106a / CR 702.106f: collects every name the engine asks for and sends
 *  them as one answer, so a double agenda looks like any other agenda to the
 *  table. The engine validates the answer; a rejected one simply starts over. */
export function SecretAgendaModal({ data }: { data: SecretAgendaChoice["data"] }) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const [names, setNames] = useState<string[]>([]);

  const handleName = (name: string) => {
    const next = [...names, name];
    if (next.length < data.name_count) {
      setNames(next);
      return;
    }
    setNames([]);
    dispatch({ type: "ChooseSecretAgendaNames", data: { names: next } });
  };

  return (
    <CardNameSearch
      key={names.length}
      title={t("namedChoice.secretAgendaTitle", {
        current: names.length + 1,
        total: data.name_count,
      })}
      subtitle={t("namedChoice.secretAgendaSubtitle")}
      onConfirm={handleName}
    />
  );
}

export function NamedChoiceModal({ data }: { data: OptionChoice["data"] }) {
  const promptIdentity = useGameStore((s) => s.gameState?.derived?.waiting_for_identity);
  const typeKey = getChoiceTypeKey(data.choice_type);
  // CR 201.4: the open card-name prompt publishes no options (any card name may
  // be typed). A closed card-name domain (Garth One-Eye) publishes exactly its
  // legal names, so it renders them like any other enumerated choice.
  if (typeKey === "CardName" && data.options.length === 0) {
    return <CardNameSearch />;
  }
  // CR 107.1a/b: the engine publishes a free-entry contract when the answer is
  // typed rather than picked from `options`. Its PRESENCE — not any reading of
  // `choice_type`'s serialized shape — selects the numeric form; an enumerated
  // choice carries no contract and keeps its grid.
  const freeEntry = "free_entry" in data ? data.free_entry : undefined;
  if (freeEntry?.kind === "Number") {
    return <NumberEntry contract={freeEntry} />;
  }
  const answerSeat = "persist_player" in data ? data.persist_player : undefined;
  const subjectId = "decision_subject_id" in data ? data.decision_subject_id : undefined;
  return (
    <ButtonGrid
      key={promptIdentity ?? `${typeKey}/${data.player}/${answerSeat}/${subjectId}`}
      data={data}
      typeKey={typeKey}
    />
  );
}

/** CR 107.1a/b: free-entry numeric prompt, rendered and bounded entirely from
 *  the engine's published contract.
 *
 *  The engine validates the submitted answer authoritatively
 *  (`ChoiceType::accepts_free_entry_answer`) against the same bounds it
 *  published here, so this check can only ever agree with it. Deriving the
 *  bounds locally instead — from the choice type's shape, or from a hard-coded
 *  numeric ceiling — would make the client a second authority, free to reject a
 *  value the engine accepts and to drift when the engine's domain changes. */
function NumberEntry({ contract }: { contract: FreeEntry }) {
  const { min, max } = contract;
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const [value, setValue] = useState(String(min));
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    inputRef.current?.focus();
    inputRef.current?.select();
  }, []);

  const parsed = /^\d+$/.test(value.trim()) ? Number(value.trim()) : null;
  const valid =
    parsed !== null &&
    Number.isSafeInteger(parsed) &&
    parsed >= min &&
    parsed <= max;

  const confirm = useCallback(() => {
    if (valid) {
      dispatch({ type: "ChooseOption", data: { choice: String(parsed) } });
    }
  }, [dispatch, parsed, valid]);

  return (
    <ChoiceOverlay
      title={t("namedChoice.title.numberRange")}
      subtitle={t("namedChoice.numberSubtitle", { min })}
      footer={<ConfirmButton onClick={confirm} disabled={!valid} />}
    >
      <input
        ref={inputRef}
        type="text"
        inputMode="numeric"
        value={value}
        onChange={(e) => setValue(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && valid) {
            e.preventDefault();
            confirm();
          }
        }}
        className="w-40 rounded-lg border-2 border-gray-600 bg-gray-900/90 px-4 py-3 text-center text-xl text-white outline-none transition focus:border-cyan-400"
      />
    </ChoiceOverlay>
  );
}

interface CardNameSearchProps {
  title?: string;
  subtitle?: string;
  onConfirm?: (name: string) => void;
}

function CardNameSearch({ title, subtitle, onConfirm }: CardNameSearchProps) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<string | null>(null);
  const [allNames, setAllNames] = useState<readonly string[]>([]);
  const [highlightIndex, setHighlightIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    getCardNames().then(setAllNames);
  }, []);

  useEffect(() => {
    inputRef.current?.focus();
  }, []);

  const matches = useMemo(() => {
    if (query.length < 2) return [];
    return searchNames(allNames, query, MAX_RESULTS);
  }, [query, allNames]);

  // Reset highlight when matches change
  useEffect(() => {
    setHighlightIndex(0);
  }, [matches]);

  const handleConfirm = useCallback(() => {
    if (!selected) return;
    if (onConfirm) {
      onConfirm(selected);
    } else {
      dispatch({ type: "ChooseOption", data: { choice: selected } });
    }
  }, [dispatch, onConfirm, selected]);

  const handleSelect = useCallback((name: string) => {
    setSelected(name);
    setQuery(name);
  }, []);

  const handleKeyDown = useCallback(
    (e: React.KeyboardEvent) => {
      if (selected) return;
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setHighlightIndex((i) => Math.min(i + 1, matches.length - 1));
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        setHighlightIndex((i) => Math.max(i - 1, 0));
      } else if (e.key === "Enter" && matches[highlightIndex]) {
        e.preventDefault();
        handleSelect(matches[highlightIndex]);
      }
    },
    [selected, matches, highlightIndex, handleSelect],
  );

  const showResults = matches.length > 0 && !selected;

  return (
    <ChoiceOverlay title={title ?? t("namedChoice.title.cardName")} subtitle={subtitle ?? t("namedChoice.searchSubtitle")} footer={<ConfirmButton onClick={handleConfirm} disabled={!selected} />}>
      <div className="flex w-full max-w-md flex-col items-center gap-3">
        <div className="relative w-full">
          <input
            ref={inputRef}
            type="text"
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setSelected(null);
            }}
            onKeyDown={handleKeyDown}
            placeholder={t("namedChoice.searchPlaceholder")}
            className="w-full rounded-lg border-2 border-gray-600 bg-gray-900/90 px-4 py-3 text-base text-white placeholder-gray-500 outline-none transition focus:border-cyan-400"
          />
          {selected && (
            <button
              onClick={() => {
                setSelected(null);
                setQuery("");
                inputRef.current?.focus();
              }}
              className="absolute top-1/2 right-3 -translate-y-1/2 text-gray-400 hover:text-white"
            >
              &times;
            </button>
          )}
        </div>

        {showResults && (
          <motion.div
            className="w-full overflow-hidden rounded-lg border border-gray-700 bg-gray-900/95 shadow-lg shadow-black/40"
            initial={{ opacity: 0, y: -4 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.15 }}
          >
            {matches.map((name, i) => (
              <button
                key={name}
                className={`w-full px-4 py-2 text-left text-sm transition ${
                  i === highlightIndex
                    ? "bg-cyan-500/20 text-white"
                    : "text-gray-300 hover:bg-gray-800 hover:text-white"
                } ${i < matches.length - 1 ? "border-b border-gray-800/60" : ""}`}
                onClick={() => handleSelect(name)}
                onMouseEnter={() => setHighlightIndex(i)}
              >
                <HighlightedName name={name} query={query} />
              </button>
            ))}
          </motion.div>
        )}

        {query.length >= 2 && matches.length === 0 && !selected && (
          <p className="text-sm text-gray-500">{t("namedChoice.noCardsFound")}</p>
        )}

        {selected && (
          <motion.div
            className="mt-2 rounded-lg border border-emerald-500/40 bg-emerald-500/10 px-6 py-3 text-lg font-semibold text-emerald-300"
            initial={{ opacity: 0, scale: 0.95 }}
            animate={{ opacity: 1, scale: 1 }}
            transition={{ duration: 0.2 }}
          >
            {selected}
          </motion.div>
        )}
      </div>
    </ChoiceOverlay>
  );
}

/** Highlights the matching portion of a card name. */
function HighlightedName({ name, query }: { name: string; query: string }) {
  const idx = name.toLowerCase().indexOf(query.toLowerCase());
  if (idx === -1) return <>{name}</>;
  return (
    <>
      {name.slice(0, idx)}
      <span className="font-semibold text-cyan-300">
        {name.slice(idx, idx + query.length)}
      </span>
      {name.slice(idx + query.length)}
    </>
  );
}

/** Lists longer than this get a filter input so the player can narrow them
 *  (e.g. ~280 creature types, the keyword list) instead of scanning a wall of
 *  buttons. Short lists (colors, card types) render without the extra chrome. */
const FILTERABLE_OPTION_THRESHOLD = 12;

function ButtonGrid({ data, typeKey }: { data: OptionChoice["data"]; typeKey: string }) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const suggestions = useGameStore((s) => s.gameState?.derived?.named_choice_suggestions);
  const [selected, setSelected] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const filterRef = useRef<HTMLInputElement>(null);
  // CR 608.2c + CR 608.2d: a per-object choice ("for each of those permanents,
  // choose a different opponent") publishes the object the answer is for;
  // render it through the shared card display, nothing derived client-side.
  const subjectId = "decision_subject_id" in data ? data.decision_subject_id : undefined;
  const subject = useGameStore((s) =>
    subjectId == null ? undefined : s.gameState?.objects[subjectId],
  );

  const handleConfirm = useCallback(() => {
    if (selected !== null) {
      dispatch({ type: "ChooseOption", data: { choice: selected } });
    }
  }, [dispatch, selected]);

  const answerSeat = "persist_player" in data ? data.persist_player : undefined;
  const ordersPlayers = "purpose" in data && data.purpose === "PerPlayerChoiceOrder";
  const subtitle = ordersPlayers
    ? t("zoneOpponentChooser.orderSubtitle")
    : "substituted_quality" in data && data.substituted_quality
      ? t("zoneOpponentChooser.substituteSubtitle")
      : answerSeat != null && answerSeat !== data.player
        ? t("namedChoice.delegatedSubtitle", {
            player: getPlayerDisplayName(answerSeat, undefined, "seat"),
          })
        : t("namedChoice.buttonSubtitle");
  const title = ordersPlayers
    ? t("zoneOpponentChooser.orderTitle")
    : t(CHOICE_TYPE_TITLE_KEYS.get(typeKey) ?? "namedChoice.title.fallback");
  const isPlayerChoice = typeKey === "Player" || typeKey === "Opponent";
  const showFilter = !isPlayerChoice && data.options.length > FILTERABLE_OPTION_THRESHOLD;

  const visibleOptions = useMemo(() => {
    if (query.trim() === "") {
      // Suggestions only lead a list the player can also search, so every
      // legal option stays reachable.
      return showFilter && typeKey === "CreatureType" && suggestions?.length
        ? suggestions
        : data.options;
    }
    if (!showFilter) return data.options;
    const lower = query.trim().toLowerCase();
    return data.options.filter((option) => option.toLowerCase().includes(lower));
  }, [showFilter, query, data.options, suggestions, typeKey]);

  return (
    <ChoiceOverlay
      title={title}
      subtitle={subtitle}
      widthClassName="w-fit max-w-full"
      maxWidthClassName="max-w-3xl"
      footer={<ConfirmButton onClick={handleConfirm} disabled={selected === null} />}
    >
      {"prior_quality_choices" in data && !!data.prior_quality_choices?.length && (
        <ul className="mx-auto mb-4 w-full max-w-sm px-6 text-sm">
          {data.prior_quality_choices.map(([seat, answer]) => (
            <li key={seat}>{getPlayerDisplayName(seat, undefined, "seat")} · {answer}</li>
          ))}
        </ul>
      )}
      {subject && (
        <div className="mx-auto mb-4 w-full max-w-sm px-6" data-testid="named-choice-subject">
          <CardTextboxPreview
            cardName={subject.name}
            ownerPrinting={subject.printing}
            ownerPrintedRef={subject.printed_ref}
          />
        </div>
      )}
      {showFilter && (
        <div className="mx-auto mb-4 w-full max-w-md">
          <input
            ref={filterRef}
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={t("namedChoice.filterPlaceholder")}
            autoFocus
            className="w-full rounded-lg border-2 border-gray-600 bg-gray-900/90 px-4 py-2.5 text-base text-white placeholder-gray-500 outline-none transition focus:border-cyan-400"
          />
        </div>
      )}
      <div
        className={`mx-auto mb-6 max-w-3xl gap-3 sm:mb-10 ${
          isPlayerChoice
            ? "flex w-full min-w-[18rem] flex-col px-6"
            : "flex w-fit flex-wrap items-center justify-center"
        }`}
      >
        {visibleOptions.map((option, index) => {
          const isSelected = selected === option;
          const onClick = () => setSelected(isSelected ? null : option);
          if (isPlayerChoice) {
            return (
              <PlayerOptionButton
                key={option}
                option={option}
                fallback={ordersPlayers ? "seat" : "opponent"}
                isSelected={isSelected}
                index={index}
                onClick={onClick}
              />
            );
          }
          return (
            <motion.button
              key={option}
              className={`min-h-11 rounded-lg border-2 px-4 py-3 text-sm font-semibold transition sm:px-5 sm:text-base ${
                isSelected
                  ? "border-emerald-400 bg-emerald-500/30 text-white"
                  : "border-gray-600 bg-gray-800/80 text-gray-300 hover:border-gray-400 hover:text-white"
              }`}
              initial={showFilter ? false : { opacity: 0, y: 20, scale: 0.95 }}
              animate={{ opacity: 1, y: 0, scale: 1 }}
              transition={
                showFilter ? undefined : { delay: 0.05 + index * 0.03, duration: 0.25 }
              }
              whileHover={{ scale: 1.05 }}
              onClick={onClick}
            >
              {option}
            </motion.button>
          );
        })}
      </div>
      {showFilter && visibleOptions.length === 0 && (
        <p className="mb-6 text-center text-sm text-gray-500">{t("namedChoice.noOptionsMatch")}</p>
      )}
    </ChoiceOverlay>
  );
}

/** Player/Opponent option: avatar + display name + seat color accent. The
 *  engine sends `PlayerId.0.to_string()` (e.g. "0", "1") as the option id;
 *  we render presentation here and pass the raw id back on confirm. */
function PlayerOptionButton({
  option,
  fallback,
  isSelected,
  index,
  onClick,
}: {
  option: string;
  fallback: NonNullable<Parameters<typeof getPlayerDisplayName>[2]>;
  isSelected: boolean;
  index: number;
  onClick: () => void;
}) {
  const playerId = Number(option) as PlayerId;
  const myId = usePlayerId();
  const seatColor = useSeatColor(playerId);
  const avatarIdentity = useMultiplayerStore((s) => s.playerAvatars.get(playerId) ?? null);
  const avatar = usePlayerAvatarImage(avatarIdentity);
  const displayName = getPlayerDisplayName(playerId, myId, fallback);
  const activeAvatarSrc = avatar.src;

  return (
    <motion.button
      type="button"
      className={`flex w-full min-h-14 items-center gap-3 rounded-lg border-2 px-3 py-2 text-left font-semibold transition sm:px-4 ${
        isSelected ? "bg-emerald-500/20 text-white" : "bg-gray-800/80 text-gray-200 hover:text-white"
      }`}
      style={{
        borderColor: isSelected ? "#34D399" : `${seatColor}cc`,
        boxShadow: isSelected
          ? `0 0 0 1px ${seatColor}88, 0 0 14px ${seatColor}55`
          : `0 0 0 1px ${seatColor}33`,
      }}
      initial={{ opacity: 0, y: 20, scale: 0.95 }}
      animate={{ opacity: 1, y: 0, scale: 1 }}
      transition={{ delay: 0.05 + index * 0.03, duration: 0.25 }}
      whileHover={{ scale: 1.04 }}
      onClick={onClick}
      aria-label={displayName}
    >
      <span
        className="relative h-10 w-9 shrink-0 overflow-hidden rounded-md border bg-slate-950"
        style={{ borderColor: `${seatColor}cc` }}
      >
        {activeAvatarSrc ? (
          <img
            src={activeAvatarSrc}
            alt=""
            className="h-full w-full object-cover"
            onError={() => avatar.advanceFailedSource(activeAvatarSrc)}
          />
        ) : (
          <span
            className="flex h-full w-full items-center justify-center text-sm font-bold"
            style={{ color: seatColor }}
          >
            {avatarIdentity && avatar.isLoading
              ? null
              : displayName.slice(0, 1).toUpperCase()}
          </span>
        )}
        <span className="absolute inset-0 bg-gradient-to-b from-white/12 via-transparent to-black/35" />
      </span>
      <span className="text-sm sm:text-base" style={{ color: isSelected ? undefined : seatColor }}>
        {displayName}
      </span>
    </motion.button>
  );
}
