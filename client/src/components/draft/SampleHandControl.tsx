import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import {
  drawSampleHand,
  type DraftKind,
  type SampleDeckCard,
  type SampleHand,
  type SampleHandAction,
} from "../../adapter/draft-adapter";
import { menuButtonClass } from "../menu/buttonStyles";
import { ModalPanelShell } from "../ui/ModalPanelShell";
import { DraftCardTile } from "./DraftCardTile";

interface SampleHandControlProps {
  kind: DraftKind;
  /** Engine-projected deck copies from `DraftWorkspaceDeckAnalysis.sample_deck`. */
  deck: readonly SampleDeckCard[];
  /** The deck's designated commanders. */
  commanders: readonly string[];
  /** Styles the trigger in the caller's button system, given whether it is disabled. */
  triggerClassName: (disabled: boolean) => string;
}

function randomSeed(): number {
  return Math.floor(Math.random() * 0xffffffff);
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

type SampleAnswer =
  | { status: "ready"; requestId: number; hand: SampleHand }
  | { status: "unavailable"; requestId: number };

function SampleHandPlay({ kind, deck, commanders }: Pick<SampleHandControlProps, "kind" | "deck" | "commanders">) {
  const { t } = useTranslation("draft");
  const handRef = useRef<HTMLUListElement>(null);
  const requestIdRef = useRef(0);
  const deckRef = useRef({ kind, deck, commanders });
  deckRef.current = { kind, deck, commanders };

  const [activeRequestId, setActiveRequestId] = useState(0);
  const [answer, setAnswer] = useState<SampleAnswer | null>(null);

  // By value: the builder hands over equal lists on every render.
  const deckKey = JSON.stringify([kind, deck, commanders]);

  const dispatchAction = useCallback((action: SampleHandAction, currentHand: SampleHand | null) => {
    const requestId = requestIdRef.current + 1;
    requestIdRef.current = requestId;
    setActiveRequestId(requestId);
    const { kind: currentKind, deck: currentDeck, commanders: currentCommanders } = deckRef.current;
    void drawSampleHand({
      kind: currentKind,
      deck: [...currentDeck],
      commanders: [...currentCommanders],
      state: action.kind === "new_hand" ? null : currentHand?.state ?? null,
      action,
    }).then(
      (hand) => {
        if (requestIdRef.current === requestId) {
          setAnswer({ status: "ready", requestId, hand });
        }
      },
      () => {
        if (requestIdRef.current === requestId) {
          setAnswer({ status: "unavailable", requestId });
        }
      },
    );
  }, []);

  useEffect(() => {
    dispatchAction({ kind: "new_hand", seed: randomSeed() }, null);
    return () => {
      // Invalidate any in-flight request when unmounting or when the deck changes.
      requestIdRef.current += 1;
    };
  }, [deckKey, dispatchAction]);

  const isCurrent = answer !== null && answer.requestId === activeRequestId;
  if (isCurrent && answer.status === "unavailable") {
    return <p role="alert" className="text-sm text-amber-300/80">{t("sampleHand.unavailable")}</p>;
  }

  // Controls bind strictly to the settled answer for `activeRequestId`.
  // While any request is pending, `currentHand` is `null` so stale buttons
  // cannot dispatch against a hand being replaced.
  const currentHand = isCurrent && answer.status === "ready" ? answer.hand : null;
  const displayedHand = answer?.status === "ready" ? answer.hand : null;

  const mulliganAction = currentHand?.available_actions.find(
    (candidate): candidate is Extract<SampleHandAction, { kind: "mulligan" }> => candidate.kind === "mulligan",
  ) ?? null;
  const drawAction = currentHand?.available_actions.find(
    (candidate): candidate is Extract<SampleHandAction, { kind: "draw" }> => candidate.kind === "draw",
  ) ?? null;
  const bottomActions = new Map<string, Extract<SampleHandAction, { kind: "put_on_bottom" }>>();
  if (currentHand !== null) {
    for (const candidate of currentHand.available_actions) {
      if (candidate.kind === "put_on_bottom") {
        bottomActions.set(candidate.instance_id, candidate);
      }
    }
  }

  const choosing = displayedHand !== null && displayedHand.cards_to_bottom > 0;
  const putOnBottom = (bottomAction: Extract<SampleHandAction, { kind: "put_on_bottom" }>) => {
    if (currentHand === null) return;
    dispatchAction(bottomAction, currentHand);
    // The chosen card leaves the hand and takes its focus along.
    handRef.current?.focus();
  };
  const actionButton = (label: string, tone: "emerald" | "neutral", enabled: boolean, onClick: () => void) => (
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
        {actionButton(
          t("sampleHand.newHand"),
          "emerald",
          true,
          () => dispatchAction({ kind: "new_hand", seed: randomSeed() }, null),
        )}
        {actionButton(
          t("sampleHand.mulligan"),
          "neutral",
          mulliganAction !== null,
          () => { if (mulliganAction !== null && currentHand !== null) dispatchAction(mulliganAction, currentHand); },
        )}
        {actionButton(
          t("sampleHand.draw"),
          "neutral",
          drawAction !== null,
          () => { if (drawAction !== null && currentHand !== null) dispatchAction(drawAction, currentHand); },
        )}
        <p role="status" className="text-sm text-fg-muted">
          {displayedHand !== null && (choosing
            ? t("sampleHand.chooseBottom", { count: displayedHand.cards_to_bottom })
            : t("sampleHand.summary", { hand: displayedHand.hand.length, library: displayedHand.library_count }))}
        </p>
      </div>
      <ul
        ref={handRef}
        tabIndex={-1}
        aria-label={t("sampleHand.hand")}
        className="grid grid-cols-3 gap-2 outline-none sm:grid-cols-4 lg:grid-cols-7"
      >
        {displayedHand?.hand.map((card) => {
          const bottomAction = bottomActions.get(card.instance_id);
          const tile = <DraftCardTile card={card} />;
          return (
            <li key={card.instance_id} className="overflow-hidden rounded-[4.75%] ring-1 ring-white/10">
              {choosing ? (
                <button
                  type="button"
                  disabled={bottomAction === undefined}
                  aria-label={t("sampleHand.bottomCard", { name: card.name })}
                  onClick={() => { if (bottomAction !== undefined) putOnBottom(bottomAction); }}
                  className="block w-full cursor-pointer transition-opacity hover:opacity-70 focus-visible:opacity-70 disabled:cursor-not-allowed disabled:opacity-50"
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
