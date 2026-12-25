import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import {
  drawSampleHand,
  type DraftCardInstance,
  type DraftKind,
  type SampleHand,
  type SampleHandRequest,
} from "../../adapter/draft-adapter";
import { menuButtonClass } from "../menu/buttonStyles";
import { ModalPanelShell } from "../ui/ModalPanelShell";
import { DraftCardTile } from "./DraftCardTile";

/** A copy in the sampled deck: a drafted card, or an added one known by its name. */
export type SampleDeckCopy = Pick<DraftCardInstance, "instance_id" | "name">
  & Partial<Pick<DraftCardInstance, "set_code" | "collector_number" | "printing">>;

interface SampleHandControlProps {
  kind: DraftKind;
  deck: readonly SampleDeckCopy[];
  /** The deck's designated commanders. */
  commanders: readonly string[];
  /** Styles the trigger in the caller's button system, given whether it is disabled. */
  triggerClassName: (disabled: boolean) => string;
}

/** What the player has done with this hand. The engine turns it into the hand itself. */
type SamplePlay = Pick<SampleHandRequest, "seed" | "mulligans" | "bottomed_ids" | "draws">;

function newHand(): SamplePlay {
  return { seed: Math.floor(Math.random() * 0xffffffff), mulligans: 0, bottomed_ids: [], draws: 0 };
}

/** The button that opens sample opening hands for the deck being built. */
export function SampleHandControl({ kind, deck, commanders, triggerClassName }: SampleHandControlProps) {
  const { t } = useTranslation("draft");
  const triggerRef = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const disabled = deck.length === 0;
  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        onClick={() => setOpen(true)}
        disabled={disabled}
        aria-haspopup="dialog"
        className={triggerClassName(disabled)}
      >
        {t("sampleHand.open")}
      </button>
      <ModalPanelShell
        open={open}
        title={t("sampleHand.title")}
        onClose={() => setOpen(false)}
        maxWidthClassName="max-w-5xl"
        bodyClassName="overflow-y-auto p-4 lg:p-6"
        returnFocusRef={triggerRef}
      >
        {open && <SampleHandPlay kind={kind} deck={deck} commanders={commanders} />}
      </ModalPanelShell>
    </>
  );
}

function SampleHandPlay({ kind, deck, commanders }: Pick<SampleHandControlProps, "kind" | "deck" | "commanders">) {
  const { t } = useTranslation("draft");
  const handRef = useRef<HTMLUListElement>(null);
  const [play, setPlay] = useState(newHand);
  const [answer, setAnswer] = useState<{ hand: SampleHand } | "unavailable" | null>(null);
  // By value: the builder hands over equal lists on every render.
  const deckKey = JSON.stringify([
    kind, deck.map(({ instance_id, name }) => ({ instance_id, name })), commanders,
  ]);
  const cardsById = useMemo(() => new Map(deck.map((card) => [card.instance_id, card])), [deck]);

  useEffect(() => {
    const [sampledKind, cards, designated] = JSON.parse(deckKey) as
      [DraftKind, SampleHandRequest["deck"], string[]];
    let current = true;
    drawSampleHand({ kind: sampledKind, deck: cards, commanders: designated, ...play }).then(
      (hand) => { if (current) setAnswer({ hand }); },
      () => { if (current) setAnswer("unavailable"); },
    );
    return () => { current = false; };
  }, [deckKey, play]);

  if (answer === "unavailable") {
    return <p role="alert" className="text-sm text-amber-300/80">{t("sampleHand.unavailable")}</p>;
  }
  const hand = answer?.hand;
  const choosing = hand !== undefined && hand.cards_to_bottom > 0;
  const putOnBottom = (instanceId: string) => {
    setPlay((current) => ({ ...current, bottomed_ids: [...current.bottomed_ids, instanceId] }));
    // The chosen card leaves the hand and takes its focus along.
    handRef.current?.focus();
  };
  const action = (label: string, tone: "emerald" | "neutral", enabled: boolean, onClick: () => void) => (
    <button
      type="button"
      onClick={onClick}
      disabled={!enabled}
      className={menuButtonClass({ tone, size: "sm", disabled: !enabled, className: "min-h-11" })}
    >
      {label}
    </button>
  );

  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center gap-2">
        {action(t("sampleHand.newHand"), "emerald", true, () => setPlay(newHand()))}
        {action(t("sampleHand.mulligan"), "neutral", hand?.can_mulligan === true, () => setPlay((current) => (
          { ...current, mulligans: current.mulligans + 1 }
        )))}
        {action(t("sampleHand.draw"), "neutral", hand?.can_draw === true, () => setPlay((current) => (
          { ...current, draws: current.draws + 1 }
        )))}
        <p role="status" className="text-sm text-fg-muted">
          {hand !== undefined && (choosing
            ? t("sampleHand.chooseBottom", { count: hand.cards_to_bottom })
            : t("sampleHand.summary", { hand: hand.hand_ids.length, library: hand.library_count }))}
        </p>
      </div>
      <ul
        ref={handRef}
        tabIndex={-1}
        aria-label={t("sampleHand.hand")}
        className="grid grid-cols-3 gap-2 outline-none sm:grid-cols-4 lg:grid-cols-7"
      >
        {hand?.hand_ids.map((instanceId) => {
          const card = cardsById.get(instanceId);
          if (card === undefined) return null;
          const tile = (
            <DraftCardTile
              name={card.name}
              sourcePrinting={card.set_code !== undefined && card.collector_number !== undefined
                ? { setCode: card.set_code, collectorNumber: card.collector_number }
                : undefined}
              printing={card.printing}
            />
          );
          return (
            <li key={instanceId} className="overflow-hidden rounded-[4.75%] ring-1 ring-white/10">
              {choosing ? (
                <button
                  type="button"
                  aria-label={t("sampleHand.bottomCard", { name: card.name })}
                  onClick={() => putOnBottom(instanceId)}
                  className="block w-full cursor-pointer transition-opacity hover:opacity-70 focus-visible:opacity-70"
                >
                  {tile}
                </button>
              ) : tile}
            </li>
          );
        })}
      </ul>
    </div>
  );
}
