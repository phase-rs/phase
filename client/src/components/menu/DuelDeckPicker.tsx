import { useId, useMemo, useState, type RefObject } from "react";
import { useTranslation } from "react-i18next";

import { captureSavedDeck, type SavedDeckSnapshot } from "../../constants/storage";
import { useDecks, type DeckEntry } from "../../hooks/useDecks";
import { deduplicateEntries } from "../../services/deckParser";
import { duelDeckMatchups, type DuelDeckHalf, type DuelDeckMatchup } from "../../services/duelDecks";
import { preconCopyName } from "../../services/preconDecks";
import { ModalPanelShell } from "../ui/ModalPanelShell";
import { menuButtonClass } from "./buttonStyles";
import { coverageTone, mainBoardCount } from "./deckHelpers";

interface DuelDeckPickerProps {
  open: boolean;
  /** Names the surface that opened the picker, above its title. */
  eyebrow: string;
  onClose: () => void;
  /**
   * The half the player takes, the half left for the opponent, and the saved copy of the
   * player's half (or its absence) that the picked button described.
   */
  onPick: (chosen: DuelDeckHalf, opposing: DuelDeckHalf, shownCopy: SavedDeckSnapshot) => void;
  returnFocusRef?: RefObject<HTMLElement | null>;
}

/**
 * Pick one half of a Duel Decks product to play against the other.
 *
 * Every product, name, card list and coverage figure comes from the precon catalog.
 */
export function DuelDeckPicker({ open, eyebrow, onClose, onPick, returnFocusRef }: DuelDeckPickerProps) {
  const { t } = useTranslation("menu");
  const { decks, status } = useDecks(open, "complete");
  const matchups = useMemo(() => (decks ? duelDeckMatchups(decks) : []), [decks]);

  return (
    <ModalPanelShell
      open={open}
      eyebrow={eyebrow}
      title={t("duelDecks.title")}
      subtitle={t("duelDecks.subtitle")}
      onClose={onClose}
      returnFocusRef={returnFocusRef}
      maxWidthClassName="max-w-3xl"
      bodyClassName="overflow-y-auto px-4 pt-4 lg:px-6 lg:pt-6"
    >
      {status === "loading" ? (
        <p className="p-8 text-center text-sm text-slate-500">{t("precon.loadingCatalog")}</p>
      ) : status === "error" ? (
        <p className="p-8 text-center text-sm text-rose-300/90">{t("precon.loadFailed")}</p>
      ) : matchups.length === 0 ? (
        <p className="p-8 text-center text-sm text-slate-500">{t("duelDecks.empty")}</p>
      ) : (
        <ul className="flex flex-col gap-2.5 pb-4 lg:pb-6">
          {matchups.map((matchup) => (
            <MatchupRow key={matchup.code} matchup={matchup} onPick={onPick} />
          ))}
        </ul>
      )}
    </ModalPanelShell>
  );
}

function MatchupRow({
  matchup,
  onPick,
}: {
  matchup: DuelDeckMatchup;
  onPick: DuelDeckPickerProps["onPick"];
}) {
  const { t } = useTranslation("menu");
  const [showLists, setShowLists] = useState(false);
  const headingId = useId();
  const listsId = useId();
  const [first, second] = matchup.halves;

  return (
    <li
      aria-labelledby={headingId}
      className="flex flex-col gap-3 rounded-[8px] border border-white/10 bg-white/4 px-4 py-3.5"
    >
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0">
          <h3 id={headingId} className="text-base font-semibold text-white">
            {first.deck.product ?? t("duelDecks.matchup", { first: first.deck.name, second: second.deck.name })}
          </h3>
          <p className="mt-0.5 text-xs text-slate-500">
            {matchup.code}
            {matchup.releaseDate && <span> · {matchup.releaseDate}</span>}
          </p>
        </div>
        <button
          type="button"
          aria-expanded={showLists}
          aria-controls={listsId}
          aria-describedby={headingId}
          onClick={() => setShowLists((shown) => !shown)}
          className="min-h-[44px] shrink-0 text-xs text-slate-400 underline-offset-2 hover:text-white hover:underline sm:min-h-0"
        >
          {showLists ? t("duelDecks.hideLists") : t("duelDecks.showLists")}
        </button>
      </div>

      <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
        {([[first, second], [second, first]] as const).map(([chosen, opposing]) => (
          <PlayHalfButton
            key={chosen.deckId}
            half={chosen}
            headingId={headingId}
            onPick={(shownCopy) => onPick(chosen, opposing, shownCopy)}
          />
        ))}
      </div>

      <div id={listsId} hidden={!showLists}>
        {showLists && (
          <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
            {matchup.halves.map(({ deckId, deck }) => (
              <DeckListColumn key={deckId} deck={deck} />
            ))}
          </div>
        )}
      </div>
    </li>
  );
}

function PlayHalfButton({
  half: { deck },
  headingId,
  onPick,
}: {
  half: DuelDeckHalf;
  headingId: string;
  onPick: (shownCopy: SavedDeckSnapshot) => void;
}) {
  const { t } = useTranslation("menu");
  const savedCopyId = useId();
  // Picking a half never overwrites a copy the player already has, so the match uses that
  // copy and not the list shown here. The click hands over the copy this render describes.
  const shownCopy = captureSavedDeck(preconCopyName(deck));
  const hasSavedCopy = shownCopy.raw !== null;

  return (
    <div className="flex flex-col gap-1">
      <button
        type="button"
        aria-describedby={hasSavedCopy ? `${headingId} ${savedCopyId}` : headingId}
        onClick={() => onPick(shownCopy)}
        className={menuButtonClass({ tone: "neutral", size: "sm" })}
      >
        <span className="flex w-full min-w-0 items-baseline justify-between gap-3">
          <span className="min-w-0 truncate">{t("duelDecks.play", { name: deck.name })}</span>
          <span className={`shrink-0 text-[11px] font-semibold ${coverageTone(deck.coveragePct)}`}>
            {deck.coveragePct}%
          </span>
        </span>
      </button>
      {hasSavedCopy && (
        <p id={savedCopyId} className="px-1 text-[11px] leading-4 text-amber-200/80">
          {t("duelDecks.savedCopy")}
        </p>
      )}
    </div>
  );
}

function DeckListColumn({ deck }: { deck: DeckEntry }) {
  const { t } = useTranslation("menu");
  const unsupported = new Set(deck.unsupported);

  return (
    <section aria-label={deck.name}>
      <h4 className="text-sm font-medium text-white">
        {deck.name}
        <span className="ml-2 text-xs font-normal text-slate-500">
          {t("precon.cardCount", { count: mainBoardCount(deck) })}
        </span>
      </h4>
      <ul className="mt-1.5 flex flex-col gap-0.5 text-xs text-slate-300">
        {/* The catalog lists a card once per printing. */}
        {deduplicateEntries(deck.mainBoard).map((card) => (
          <li key={card.name} className="flex gap-2">
            <span className="w-5 shrink-0 text-right text-slate-500">{card.count}</span>
            <span className={unsupported.has(card.name) ? "text-amber-300" : undefined}>
              {card.name}
              {unsupported.has(card.name) && (
                <span className="text-amber-300/70"> · {t("duelDecks.unsupportedCard")}</span>
              )}
            </span>
          </li>
        ))}
      </ul>
    </section>
  );
}
