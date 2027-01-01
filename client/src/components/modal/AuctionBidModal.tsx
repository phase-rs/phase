import { useTranslation } from "react-i18next";

import type { PlayerId, WaitingFor } from "../../adapter/types.ts";
import { useGameDispatch } from "../../hooks/useGameDispatch.ts";
import { getPlayerDisplayName } from "../../stores/multiplayerStore.ts";
import { joinSeatNames } from "../../viewmodel/seatList.ts";
import { CancelButton, ChoiceOverlay } from "./ChoiceOverlay.tsx";
import { NumberEntry } from "./NumberEntry.tsx";

type AuctionBid = Extract<WaitingFor, { type: "AuctionBid" }>;

/** CR 608.2d: one seat's turn in a life auction. Bids may exceed the bidder's life
 *  total, so the entry is bounded only by the range the engine publishes. */
export function AuctionBidModal({ data }: { data: AuctionBid["data"] }) {
  const { t, i18n } = useTranslation("game");
  const dispatch = useGameDispatch();
  const { high, raise, outstanding, controller, player } = data;
  const name = (seat: PlayerId) => getPlayerDisplayName(seat, undefined, "seat");
  const submit = (amount: number | null) => dispatch({ type: "SubmitBid", data: { amount } });

  const title = t("auctionBid.title");
  const subtitle = high
    ? t("auctionBid.high", { player: name(high.bidder), amount: high.amount })
    : player === controller
      ? t("auctionBid.opening")
      : t("auctionBid.substitute", { player: name(controller) });
  const pending = outstanding.length > 0 && (
    <p className="mb-3 text-center text-sm text-gray-300">
      {t("auctionBid.outstanding", { players: joinSeatNames(outstanding.map(name), i18n.language) })}
    </p>
  );
  const decline = high && (
    <div className="mx-auto mt-2 max-w-xs">
      <CancelButton label={t("auctionBid.decline")} onClick={() => submit(null)} />
    </div>
  );

  if (raise === null) {
    return (
      <ChoiceOverlay title={title} subtitle={subtitle} footer={decline}>
        {pending}
        <p className="text-center text-gray-300">{t("auctionBid.cannotRaise")}</p>
      </ChoiceOverlay>
    );
  }

  return (
    <NumberEntry
      contract={raise}
      title={title}
      subtitle={subtitle}
      inputClassName="mx-auto w-48"
      submitLabel={t("auctionBid.bid")}
      onSubmit={submit}
      secondaryAction={decline}
    >
      {pending}
      <p className="mb-2 text-center text-sm text-gray-300">
        {t("auctionBid.minimum", { min: raise.min })}
      </p>
    </NumberEntry>
  );
}
