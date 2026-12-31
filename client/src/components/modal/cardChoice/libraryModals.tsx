import { Fragment, useCallback, useState } from "react";
import { motion, Reorder } from "framer-motion";
import { useTranslation } from "react-i18next";
import { create } from "zustand";

import type { ObjectId, WaitingFor } from "../../../adapter/types";
import { CardImage } from "../../card/CardImage";
import { objectImageProps } from "../../../services/cardImageLookup";
import { stackEntryDescription } from "../../../utils/stackEntryDescription.ts";
import { useGameStore } from "../../../stores/gameStore";
import { dispatchInteraction } from "../../../game/dispatch";
import { getOpponentDisplayName } from "../../../stores/multiplayerStore";
import { useGameDispatch } from "../../../hooks/useGameDispatch";
import { useHorizontalScroll } from "../../../hooks/useHorizontalScroll.ts";
import { useInspectHoverProps } from "../../../hooks/useInspectHoverProps";
import { useIsCompactHeight } from "../../../hooks/useIsCompactHeight.ts";
import { useMediaQuery } from "../../../hooks/useMediaQuery.ts";
import { ChoiceHeaderConfirm, ChoiceOverlay, ConfirmButton, ScrollableCardStrip } from "../ChoiceOverlay";
import { PlacementOrderStrip } from "../reorder/PlacementOrderStrip";
import { ReorderCardItem } from "../reorder/ReorderCardItem";
import { ReorderableCardStrip } from "../reorder/ReorderableCardStrip";
import { isReorderOf, useReorderList } from "../reorder/useReorderList";
import { CHOICE_CARD_IMAGE_CLASS } from "./shared";

type ScryChoice = Extract<WaitingFor, { type: "ScryChoice" }>;
type ArrangePlanarDeckTopChoice = Extract<
  WaitingFor,
  { type: "ArrangePlanarDeckTopChoice" }
>;
type CoinFlipKeepChoice = Extract<WaitingFor, { type: "CoinFlipKeepChoice" }>;
type DieKeepChoice = Extract<WaitingFor, { type: "DieKeepChoice" }>;
type DigChoice = Extract<WaitingFor, { type: "DigChoice" }>;
type DigRestSplitChoice = Extract<WaitingFor, { type: "DigRestSplitChoice" }>;
type SurveilChoice = Extract<WaitingFor, { type: "SurveilChoice" }>;
type RevealChoice = Extract<WaitingFor, { type: "RevealChoice" }>;
type RippleBottomOrder = Extract<WaitingFor, { type: "RippleBottomOrder" }>;
type DigBottomOrder = Extract<WaitingFor, { type: "DigBottomOrder" }>;
type RevealUntilBottomOrder = Extract<
  WaitingFor,
  { type: "RevealUntilBottomOrder" }
>;

export function ReorderableTopChoice({
  cards,
  title,
  subtitle,
  keepLabel,
  restLabel,
  reorderHint,
  keepTone,
  exactKeepCount,
}: {
  cards: ObjectId[];
  title: string;
  subtitle: string;
  keepLabel: string;
  restLabel: string;
  reorderHint: string;
  keepTone: "emerald" | "blue";
  exactKeepCount?: number;
}) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();
  const compactHeight = useIsCompactHeight(375);
  const coarsePointer = useMediaQuery("(pointer: coarse)");
  const isCompactHeight = compactHeight && coarsePointer;
  const { order, setOrder, move, canMove } = useReorderList(cards);
  const [restSet, setRestSet] = useState<Set<ObjectId>>(new Set());
  const scrollRef = useHorizontalScroll<HTMLDivElement>({ drag: false });
  const allowsReordering = exactKeepCount === undefined || exactKeepCount > 1;

  const toggleRest = useCallback((id: ObjectId) => {
    const next = new Set(restSet);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    setRestSet(next);
    // SelectCards carries only kept order. Display the omitted cards in the
    // original prompt order that the resolver uses, even after top reordering.
    setOrder((current) => [
      ...current.filter((card) => !next.has(card)),
      ...cards.filter((card) => next.has(card)),
    ]);
  }, [cards, restSet, setOrder]);

  const canMoveKept = useCallback(
    (from: number, to: number) =>
      allowsReordering && canMove(from, to) && !restSet.has(order[from]) && !restSet.has(order[to]),
    [allowsReordering, canMove, order, restSet],
  );
  const moveKept = useCallback((from: number, to: number) => {
    if (canMoveKept(from, to)) move(from, to);
  }, [canMoveKept, move]);
  const handleReorder = useCallback((next: ObjectId[]) => {
    // Drag permutations must leave the unsubmitted rest suffix untouched too.
    if (!allowsReordering || next.some((id, index) =>
      (restSet.has(id) || restSet.has(order[index])) && id !== order[index],
    )) {
      // Framer releases its reorder guard only after the group renders.
      // A fresh array commits the unchanged arrangement even on rejection.
      setOrder([...order]);
      return;
    }
    setOrder(next);
  }, [allowsReordering, order, restSet, setOrder]);

  const handleConfirm = useCallback(() => {
    const keep = order.filter((id) => !restSet.has(id));
    if (exactKeepCount !== undefined && keep.length !== exactKeepCount) {
      return;
    }
    dispatch({ type: "SelectCards", data: { cards: keep } });
  }, [dispatch, exactKeepCount, order, restSet]);

  if (!objects) return null;

  const overlayWidthClassName =
    cards.length <= 1
      ? "max-w-[22rem] sm:max-w-[26rem] lg:max-w-[30rem]"
      : cards.length === 2
        ? "max-w-[30rem] sm:max-w-[38rem] lg:max-w-[46rem]"
        : "max-w-[38rem] sm:max-w-[48rem] lg:max-w-[58rem]";

  const keepRing =
    keepTone === "emerald"
      ? "ring-emerald-400/70 hover:shadow-[0_0_16px_rgba(100,220,150,0.3)]"
      : "ring-blue-400/70 hover:shadow-[0_0_16px_rgba(100,150,255,0.3)]";
  const keepBtn = keepTone === "emerald" ? "bg-emerald-500/80" : "bg-blue-500/80";
  const keepBadge = keepTone === "emerald" ? "bg-emerald-500/90" : "bg-blue-500/90";
  const keepOrder = order.filter((id) => !restSet.has(id));

  // On a touch screen under 375px tall the footer pushes the cards and their move buttons off
  // screen: one header line carries the instruction and the confirm, as the
  // other card choices do on a short screen. From 375px they fit as they are.
  const overlayChrome = isCompactHeight
    ? {
        title: t("choiceOverlay.titleWithInstruction", { title, instruction: subtitle }),
        headerActions: <ChoiceHeaderConfirm onClick={handleConfirm} />,
      }
    : { title, subtitle, footer: <ConfirmButton onClick={handleConfirm} /> };

  return (
    <ChoiceOverlay
      {...overlayChrome}
      maxWidthClassName={overlayWidthClassName}
    >
      <div ref={scrollRef} className="flex min-h-0 flex-1 overflow-x-auto">
        <Reorder.Group
          as="div"
          axis="x"
          values={order}
          onReorder={handleReorder}
          layoutScroll
          className="mx-auto flex w-max items-center gap-2 px-1 py-2 lg:gap-3"
        >
          {order.map((id, index) => {
          const obj = objects[id];
          if (!obj) return null;
          const isRest = restSet.has(id);
          const position = keepOrder.indexOf(id) + 1;
          return (
            <ReorderCardItem
              key={id}
              id={id}
              index={index}
              cardName={obj.name}
              move={moveKept}
              canMove={canMoveKept}
            >
              <div
                className={`relative rounded-lg ring-2 transition ${
                  isRest ? "opacity-50 ring-red-400/70" : keepRing
                }`}
                {...hoverProps(id)}
              >
                <CardImage
                  {...objectImageProps(obj)}
                  size="normal"
                  className={CHOICE_CARD_IMAGE_CLASS}
                />
                {!isRest && (
                  <div
                    className={`pointer-events-none absolute left-1 top-1 flex h-6 w-6 items-center justify-center rounded-full text-xs font-bold text-white ${keepBadge}`}
                  >
                    {position}
                  </div>
                )}
              </div>
              <button
                onClick={() => toggleRest(id)}
                className={`rounded-full px-3 py-1 text-xs font-bold text-white transition ${
                  isRest ? "bg-red-500/80" : keepBtn
                }`}
              >
                {isRest ? restLabel : keepLabel}
              </button>
            </ReorderCardItem>
          );
        })}
        </Reorder.Group>
      </div>
      {allowsReordering && (
        <p className="mt-1 shrink-0 text-center text-xs text-slate-400">{reorderHint}</p>
      )}
    </ChoiceOverlay>
  );
}

type LibraryArrangementChoice = Extract<WaitingFor, { type: "LibraryTopArrangement" }>;

// A concession can replace the modal and rotate the interaction ID while the
// previous response is pending. Scope the lock to the game's arrangement flow.
const usePendingLibraryArrangements = create<ReadonlySet<number>>(() => new Set());

export function LibraryTopArrangementModal({ data }: { data: LibraryArrangementChoice["data"] }) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const interactionId = useGameStore((s) => s.viewerInteraction?.opportunities.find(
    ({ response }) =>
      response.type === "schema" && response.data.spec.type === "libraryTopArrangement",
  )?.interactionId);
  const hoverProps = useInspectHoverProps();
  const [arrangements, setArrangements] = useState(() =>
    data.sets.map(({ holder, cards }) => ({ holder, top: cards, bottom: [] as ObjectId[] })),
  );
  const session = useGameStore((s) => s.gameSessionGeneration);
  const isSubmitting = usePendingLibraryArrangements((pending) => pending.has(session));

  function reorder(holder: number, pile: "top" | "bottom", order: ObjectId[]) {
    setArrangements((current) =>
      current.map((entry) => entry.holder === holder ? { ...entry, [pile]: order } : entry),
    );
  }

  function move(holder: number, pile: "top" | "bottom", id: ObjectId) {
    const other = pile === "top" ? "bottom" : "top";
    setArrangements((current) => current.map((entry) => {
      if (entry.holder !== holder) return entry;
      return {
        ...entry,
        [pile]: entry[pile].filter((card) => card !== id),
        [other]: [...entry[other], id],
      };
    }));
  }

  function confirm() {
    const pending = usePendingLibraryArrangements.getState();
    if (pending.has(session)) return;
    if (interactionId) {
      usePendingLibraryArrangements.setState(new Set(pending).add(session), true);
      void dispatchInteraction({
        interactionId,
        response: { type: "libraryTopArrangement", data: { arrangements } },
      }).catch(() => undefined).finally(() => {
        usePendingLibraryArrangements.setState((current) => {
          const remaining = new Set(current);
          remaining.delete(session);
          return remaining;
        }, true);
      });
    } else {
      void dispatch({ type: "ArrangeLibraryTop", data: { arrangements } });
    }
  }

  return (
    <ChoiceOverlay
      title={t("cardChoice.libraryArrangement.title")}
      subtitle={t("cardChoice.libraryArrangement.subtitle")}
      maxWidthClassName="max-w-[58rem]"
      footer={<ConfirmButton onClick={confirm} disabled={isSubmitting} />}
    >
      <div className="flex min-h-0 flex-col gap-4 overflow-auto">
        {arrangements.map(({ holder, top, bottom }) => (
          <section key={holder}>
            <h3>{t("cardChoice.libraryArrangement.library", { player: getOpponentDisplayName(holder) })}</h3>
            {(["top", "bottom"] as const).map((pile) => {
              const cards = pile === "top" ? top : bottom;
              return (
                <div key={pile} className="overflow-x-auto">
                  <h4>{t(pile === "top" ? "cardChoice.badges.top" : "cardChoice.badges.bottom")}</h4>
                  <Reorder.Group
                    axis="x"
                    values={cards}
                    onReorder={(order) => reorder(holder, pile, order)}
                    className="flex w-max gap-2"
                  >
                    {cards.map((id, index) => {
                      const card = objects?.[id];
                      return (
                        <Reorder.Item key={id} value={id} className="flex shrink-0 flex-col gap-1">
                          {card && (
                            <div {...hoverProps(id)}>
                              <CardImage {...objectImageProps(card)} size="normal" className={CHOICE_CARD_IMAGE_CLASS} />
                            </div>
                          )}
                          <button
                            type="button"
                            disabled={index === 0}
                            onClick={() => {
                              const order = cards.slice();
                              [order[index - 1], order[index]] = [order[index]!, order[index - 1]!];
                              reorder(holder, pile, order);
                            }}
                          >
                            {t("cardChoice.libraryArrangement.moveEarlier")}
                          </button>
                          <button type="button" onClick={() => move(holder, pile, id)}>
                            {t(pile === "top" ? "cardChoice.libraryArrangement.moveToBottom" : "cardChoice.libraryArrangement.moveToTop")}
                          </button>
                        </Reorder.Item>
                      );
                    })}
                  </Reorder.Group>
                </div>
              );
            })}
          </section>
        ))}
      </div>
    </ChoiceOverlay>
  );
}

export function ScryModal({ data }: { data: ScryChoice["data"] }) {
  const { t } = useTranslation("game");
  return (
    <ReorderableTopChoice
      key={data.cards.join("-")}
      cards={data.cards}
      title={t("cardChoice.scry.title")}
      subtitle={t("cardChoice.scry.subtitle", { count: data.cards.length })}
      keepLabel={t("cardChoice.badges.top")}
      restLabel={t("cardChoice.badges.bottom")}
      reorderHint={t("cardChoice.reorderHint")}
      keepTone="emerald"
    />
  );
}

export function ArrangePlanarDeckTopModal({
  data,
}: {
  data: ArrangePlanarDeckTopChoice["data"];
}) {
  const { t } = useTranslation("game");
  return (
    <ReorderableTopChoice
      key={data.cards.join("-")}
      cards={data.cards}
      title={t("cardChoice.scry.title")}
      subtitle={t("cardChoice.scry.subtitle", { count: data.cards.length })}
      keepLabel={t("cardChoice.badges.top")}
      restLabel={t("cardChoice.badges.bottom")}
      reorderHint={t("cardChoice.reorderHint")}
      keepTone="emerald"
      exactKeepCount={data.keep_on_top}
    />
  );
}

export function SurveilModal({ data }: { data: SurveilChoice["data"] }) {
  const { t } = useTranslation("game");
  return (
    <ReorderableTopChoice
      key={data.cards.join("-")}
      cards={data.cards}
      title={t("cardChoice.surveil.title")}
      subtitle={t("cardChoice.surveil.subtitle", { count: data.cards.length })}
      keepLabel={t("cardChoice.badges.keep")}
      restLabel={t("cardChoice.badges.graveyard")}
      reorderHint={t("cardChoice.reorderHint")}
      keepTone="blue"
    />
  );
}

/**
 * CR 702.60a + CR 608.2d: Ripple — "put all revealed cards not cast this way on
 * the bottom of your library in any order." The controller drags the uncast
 * pile into their chosen bottom order and confirms; every card goes to the
 * bottom in that sequence (`SelectCards` carrying the full permutation).
 */
export function RippleBottomOrderModal({
  data,
}: {
  data: RippleBottomOrder["data"];
}) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();
  const { order, setOrder, move, canMove } = useReorderList(data.cards);

  if (!objects) return null;

  return (
    <ChoiceOverlay
      title={t("cardChoice.rippleBottom.title")}
      subtitle={t("cardChoice.rippleBottom.subtitle", { count: data.cards.length })}
      maxWidthClassName="max-w-[38rem] sm:max-w-[48rem] lg:max-w-[58rem]"
      footer={
        <ConfirmButton
          onClick={() =>
            dispatch({ type: "SelectCards", data: { cards: order } })
          }
        />
      }
    >
      <ReorderableCardStrip order={order} onReorder={setOrder}>
        {order.map((id, index) => {
          const obj = objects[id];
          if (!obj) return null;
          return (
            <ReorderCardItem
              key={id}
              id={id}
              index={index}
              cardName={obj.name}
              move={move}
              canMove={canMove}
            >
              <div
                className="relative rounded-lg ring-2 ring-amber-400/70 transition hover:shadow-[0_0_16px_rgba(245,180,80,0.3)]"
                {...hoverProps(id)}
              >
                <CardImage
                  {...objectImageProps(obj)}
                  size="normal"
                  className={CHOICE_CARD_IMAGE_CLASS}
                />
                <div className="pointer-events-none absolute left-1 top-1 flex h-6 w-6 items-center justify-center rounded-full bg-amber-500/90 text-xs font-bold text-white">
                  {index + 1}
                </div>
              </div>
            </ReorderCardItem>
          );
        })}
      </ReorderableCardStrip>
      <p className="mt-1 shrink-0 text-center text-xs text-slate-400">
        {t("cardChoice.rippleBottom.hint")}
      </p>
    </ChoiceOverlay>
  );
}

/**
 * CR 701.20a + CR 608.2d: In any order bottom placement for RevealUntil
 * ("put the rest of the revealed cards on the bottom of your library in any order").
 * The player drag-reorders the revealed pile, then submits them to the
 * bottom in that sequence (`SelectCards` carrying the full permutation).
 */
export function RevealUntilBottomOrderModal({
  data,
}: {
  data: RevealUntilBottomOrder["data"] | DigBottomOrder["data"];
}) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();
  const { order, setOrder, move, canMove } = useReorderList(data.cards);

  if (!objects) return null;

  return (
    <ChoiceOverlay
      title={t("cardChoice.revealUntilBottom.title")}
      subtitle={t("cardChoice.revealUntilBottom.subtitle", { count: data.cards.length })}
      maxWidthClassName="max-w-[38rem] sm:max-w-[48rem] lg:max-w-[58rem]"
      footer={
        <ConfirmButton
          onClick={() =>
            dispatch({ type: "SelectCards", data: { cards: order } })
          }
        />
      }
    >
      <ReorderableCardStrip order={order} onReorder={setOrder}>
        {order.map((id, index) => {
          const obj = objects[id];
          if (!obj) return null;
          return (
            <ReorderCardItem
              key={id}
              id={id}
              index={index}
              cardName={obj.name}
              move={move}
              canMove={canMove}
            >
              <div
                className="relative rounded-lg ring-2 ring-amber-400/70 transition hover:shadow-[0_0_16px_rgba(245,180,80,0.3)]"
                {...hoverProps(id)}
              >
                <CardImage
                  {...objectImageProps(obj)}
                  size="normal"
                  className={CHOICE_CARD_IMAGE_CLASS}
                />
                <div className="pointer-events-none absolute left-1 top-1 flex h-6 w-6 items-center justify-center rounded-full bg-amber-500/90 text-xs font-bold text-white">
                  {index + 1}
                </div>
              </div>
            </ReorderCardItem>
          );
        })}
      </ReorderableCardStrip>
      <p className="mt-1 shrink-0 text-center text-xs text-slate-400">
        {t("cardChoice.revealUntilBottom.hint")}
      </p>
    </ChoiceOverlay>
  );
}

/**
 * CR 705.1 + CR 614.1a: Krark's Thumb. The engine has flipped every coin of the
 * instruction and sends one set of coins per flip; the player keeps one coin of
 * each set. One flip answers on a single click. With several, the picks are
 * collected and sent together, because the player may compare all results first.
 */
export function CoinFlipKeepModal({ data }: { data: CoinFlipKeepChoice["data"] }) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  // A flip with a single coin leaves nothing to choose.
  const [picks, setPicks] = useState<(number | null)[]>(() =>
    data.sets.map((coins) => (coins.length === 1 ? 0 : null)),
  );
  const flipCount = data.sets.length;
  const single = flipCount === 1;
  const keepIndices = picks.filter((pick) => pick !== null);

  const keepCoins = useCallback(
    (indices: number[]) => {
      dispatch({
        type: "SelectCoinFlips",
        data: { keep_indices: indices },
      });
    },
    [dispatch],
  );

  const pickCoin = useCallback(
    (flip: number, index: number) => {
      if (single) {
        keepCoins([index]);
        return;
      }
      setPicks((prev) => prev.map((pick, i) => (i === flip ? index : pick)));
    },
    [keepCoins, single],
  );

  return (
    <ChoiceOverlay
      title={t("coinFlip.keep.title")}
      subtitle={t("coinFlip.keep.subtitle", { count: flipCount })}
      footer={
        single ? undefined : (
          <ConfirmButton
            onClick={() => keepCoins(keepIndices)}
            disabled={keepIndices.length !== flipCount}
            label={t("cardChoice.buttons.confirmCount", {
              selected: keepIndices.length,
              count: flipCount,
            })}
          />
        )
      }
    >
      <div className="flex flex-col gap-3">
        {data.sets.map((coins, flip) => {
          const label = t("coinFlip.keep.flipLabel", { number: flip + 1 });
          return (
            <div
              key={flip}
              role="group"
              aria-label={label}
              className="flex flex-wrap items-center justify-center gap-4"
            >
              {single ? null : (
                <span className="min-w-16 text-sm font-semibold text-slate-300">{label}</span>
              )}
              {coins.map((coin, index) => {
                const won = coin === "Won";
                const isPicked = !single && picks[flip] === index;
                return (
                  <motion.button
                    key={index}
                    type="button"
                    aria-pressed={single ? undefined : isPicked}
                    onClick={() => pickCoin(flip, index)}
                    className={`flex flex-col items-center gap-2 rounded-xl border px-6 py-4 ${
                      isPicked
                        ? "border-emerald-400/80 bg-emerald-500/20 ring-2 ring-emerald-400/80"
                        : "border-white/10 bg-white/5"
                    }`}
                    whileHover={{ scale: 1.05 }}
                    whileTap={{ scale: 0.98 }}
                  >
                    <span
                      className={`flex h-16 w-16 items-center justify-center rounded-full text-sm font-bold ${
                        won ? "bg-amber-400/90 text-amber-950" : "bg-slate-500/80 text-slate-100"
                      }`}
                    >
                      {won ? t("coinFlip.keep.heads") : t("coinFlip.keep.tails")}
                    </span>
                    <span
                      className={`rounded-full px-3 py-1 text-xs font-bold text-white ${
                        single || isPicked ? "bg-emerald-500/90" : "bg-slate-600/70"
                      }`}
                    >
                      {t("coinFlip.buttons.keep")}
                    </span>
                  </motion.button>
                );
              })}
            </div>
          );
        })}
      </div>
    </ChoiceOverlay>
  );
}

/**
 * CR 706.6: "If a player is instructed to ignore a roll, that roll is considered
 * to have never happened... If that player was instructed to ignore the lowest
 * roll and multiple results are tied for the lowest, the player chooses one of
 * those rolls to be ignored."
 *
 * Display only. The engine decides which rolls may be ignored and sends them in
 * `ignorable_indices`; this renders every roll for context but enables only
 * those. It must NOT compute which roll is lowest.
 *
 * CR 706.6 applies once per INSTRUCTING effect, so N stacked replacements
 * (Barbarian Class + Wyll) make `ignore_count` N. The engine rejects any
 * submission whose length is not exactly `ignore_count`, so the picks are
 * accumulated locally and dispatched once — a single-index dispatch would make
 * every stacked prompt unresolvable.
 */
export function DieKeepModal({ data }: { data: DieKeepChoice["data"] }) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const [selected, setSelected] = useState<number[]>([]);

  // CR 706.6 applies once per instructing effect, so with N stacked
  // replacements (Barbarian Class + Wyll) the roller picks N rolls to ignore.
  // The engine rejects any submission whose length is not exactly
  // `ignore_count`, so selections accumulate until that many are chosen.
  const ignoreCount = data.ignore_count;

  const toggleRoll = useCallback(
    (index: number) => {
      setSelected((prev) => {
        if (prev.includes(index)) return prev.filter((i) => i !== index);
        if (prev.length >= ignoreCount) return prev;
        return [...prev, index];
      });
    },
    [ignoreCount],
  );

  const handleConfirm = useCallback(() => {
    dispatch({
      type: "SelectDieRolls",
      data: { ignore_indices: selected },
    });
  }, [dispatch, selected]);

  const isReady = selected.length === ignoreCount;

  return (
    <ChoiceOverlay
      title={t("dieRoll.ignore.title")}
      subtitle={t("dieRoll.ignore.subtitle", { count: ignoreCount })}
      footer={
        <ConfirmButton
          onClick={handleConfirm}
          disabled={!isReady}
          label={t("cardChoice.buttons.confirmCount", {
            selected: selected.length,
            count: ignoreCount,
          })}
        />
      }
    >
      <div className="flex flex-wrap justify-center gap-4">
        {data.results.map((result, index) => {
          const selectable = data.ignorable_indices.includes(index);
          const isSelected = selected.includes(index);
          return (
            <motion.button
              key={index}
              type="button"
              disabled={!selectable}
              onClick={() => selectable && toggleRoll(index)}
              className={`flex flex-col items-center gap-2 rounded-xl border px-6 py-4 ${
                isSelected
                  ? "border-rose-400/80 bg-rose-500/20 ring-2 ring-rose-400/80"
                  : selectable
                    ? "border-white/10 bg-white/5"
                    : "cursor-not-allowed border-white/10 bg-white/5 opacity-40"
              }`}
              whileHover={selectable ? { scale: 1.05 } : undefined}
              whileTap={selectable ? { scale: 0.98 } : undefined}
            >
              <span className="flex h-16 w-16 items-center justify-center rounded-lg bg-slate-200 text-2xl font-bold text-slate-900">
                {result}
              </span>
              {selectable ? (
                <span
                  className={`rounded-full px-3 py-1 text-xs font-bold text-white ${
                    isSelected ? "bg-rose-500/90" : "bg-slate-600/70"
                  }`}
                >
                  {isSelected
                    ? t("dieRoll.buttons.ignoring")
                    : t("dieRoll.buttons.ignore")}
                </span>
              ) : (
                <span className="rounded-full bg-slate-600/70 px-3 py-1 text-xs font-bold text-slate-200">
                  {t("dieRoll.buttons.keep")}
                </span>
              )}
            </motion.button>
          );
        })}
      </div>
    </ChoiceOverlay>
  );
}

export function DigModal({ data }: { data: DigChoice["data"] }) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const resolvingEntry = useGameStore((s) => s.gameState?.resolving_stack_entry);
  const hoverProps = useInspectHoverProps();
  const [selected, setSelected] = useState<ObjectId[]>([]);

  const matchEachDescription = data.constraint?.type === "MatchEachFilter";
  const source = useGameStore((s) => s.gameState?.derived?.choice_source);
  let sourceRules: string | undefined;
  if (matchEachDescription && resolvingEntry && resolvingEntry.source_id === data.source_id) {
    sourceRules = stackEntryDescription(resolvingEntry, undefined, "~");
    if (!sourceRules && "ability" in resolvingEntry.kind.data) {
      sourceRules = resolvingEntry.kind.data.ability?.description ?? undefined;
    }
  }
  const isUpTo = data.up_to ?? false;
  const selectableSet = new Set(data.selectable_cards ?? data.cards);

  const placesOnTop = data.kept_destination === "Library";

  const toggleSelect = useCallback(
    (id: ObjectId) => {
      setSelected((prev) => {
        if (prev.includes(id)) return prev.filter((selectedId) => selectedId !== id);
        return prev.length < data.keep_count ? [...prev, id] : prev;
      });
    },
    [data.keep_count],
  );

  const handleConfirm = useCallback(() => {
    dispatch({
      type: "SelectCards",
      data: { cards: selected },
    });
  }, [dispatch, selected]);

  if (!objects) return null;

  if (data.mode === "ReorderAllToLibraryTop") {
    return <DigTopOrderModal data={data} />;
  }

  const isReady = isUpTo
    ? selected.length <= data.keep_count
    : selected.length === data.keep_count;

  const destLabel =
    placesOnTop
      ? t("cardChoice.dig.destinationTop")
      : data.kept_destination === "Battlefield"
        ? t("cardChoice.dig.destinationBattlefield")
        : t("cardChoice.dig.destinationHand");

  // The engine validates the kept set's total mana value on submission; the
  // modal only shows the printed budget.
  const budget =
    data.constraint?.type === "TotalManaValue" && data.constraint.comparator === "LE"
      ? data.constraint.value
      : null;

  const subtitle = matchEachDescription
    ? t("cardChoice.dig.subtitleMatchUpTo", { count: data.keep_count })
    : isUpTo
      ? budget != null
        ? t("cardChoice.dig.subtitleManaValueUpTo", {
          count: data.keep_count,
          value: budget,
          destination: destLabel,
        })
        : t("cardChoice.dig.subtitleUpTo", { count: data.keep_count, destination: destLabel })
      : t("cardChoice.dig.subtitleExact", { count: data.keep_count, destination: destLabel });
  const confirmLabel = t("cardChoice.buttons.confirmCount", {
    selected: selected.length,
    count: data.keep_count,
  });

  return (
    <ChoiceOverlay
      source={source}
      title={t("cardChoice.dig.title")}
      subtitle={subtitle}
      footer={
        <ConfirmButton onClick={handleConfirm} disabled={!isReady} label={confirmLabel} />
      }
    >
      {sourceRules && (
        <p className="mx-auto mb-3 max-w-xl whitespace-pre-line px-4 text-sm text-gray-300">
          {sourceRules.split("~").map((part, i) => (
            <Fragment key={i}>{i > 0 && <bdi>{source?.name ?? t("cipher.cardFallback")}</bdi>}{part}</Fragment>
          ))}
        </p>
      )}
      <ScrollableCardStrip>
        {data.cards.map((id, index) => {
          const obj = objects[id];
          if (!obj) return null;
          const selectedIndex = selected.indexOf(id);
          const isSelected = selectedIndex >= 0;
          const isSelectable = selectableSet.has(id);
          return (
            <motion.button
              key={id}
              className={`relative rounded-lg transition ${
                isSelected
                  ? "z-10 ring-2 ring-emerald-400/80"
                  : isSelectable
                    ? "hover:shadow-[0_0_16px_rgba(200,200,255,0.3)]"
                    : "opacity-40 cursor-not-allowed"
              }`}
              initial={{ opacity: 0, y: 60, scale: 0.85 }}
              animate={{
                opacity: isSelected ? 1 : isSelectable ? 0.7 : 0.3,
                y: 0,
                scale: 1,
              }}
              transition={{ delay: 0.1 + index * 0.08, duration: 0.35 }}
              whileHover={isSelectable ? { scale: 1.05, y: -6 } : undefined}
              onClick={() => isSelectable && toggleSelect(id)}
              {...hoverProps(id)}
            >
              <CardImage
                {...objectImageProps(obj)}
                size="normal"
                className={CHOICE_CARD_IMAGE_CLASS}
              />
              {isSelected && (
                <div className="absolute inset-0 flex items-center justify-center rounded-lg bg-emerald-500/20">
                  <span className="rounded-full bg-emerald-500/90 px-3 py-1 text-xs font-bold text-white">
                    {placesOnTop ? selectedIndex + 1 : t("cardChoice.badges.keep")}
                  </span>
                </div>
              )}
            </motion.button>
          );
        })}
      </ScrollableCardStrip>
      {placesOnTop && (
        <PlacementOrderStrip
          order={selected}
          onReorder={(next) =>
            setSelected((current) => isReorderOf(current, next) ? next : current)
          }
          end="top"
        />
      )}
    </ChoiceOverlay>
  );
}

function DigTopOrderModal({ data }: { data: DigChoice["data"] }) {
  const source = useGameStore((s) => s.gameState?.derived?.choice_source);
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const [order, setOrder] = useState(data.cards);

  return (
    <ChoiceOverlay
      source={source}
      title={t("cardChoice.dig.titleReorder")}
      subtitle={t("cardChoice.dig.subtitleReorder")}
      footer={
        <ConfirmButton
          onClick={() => dispatch({ type: "SelectCards", data: { cards: order } })}
          label={t("cardChoice.buttons.confirmOrder", { selected: order.length, count: order.length })}
        />
      }
    >
      <PlacementOrderStrip order={order} onReorder={setOrder} end="top" fullSize />
    </ChoiceOverlay>
  );
}

/**
 * CR 401.2 + CR 401.4 + CR 608.2d + CR 701.20e: the second stage of a Telling
 * Time-class dig. The remainder pile is fixed and every card in it is going
 * back into the SAME library; what the player decides is the whole
 * arrangement. The submitted payload is a full permutation of `data.cards`:
 * its leading `top_count` entries go on top (topmost first) and the rest go to
 * the bottom, each pile in the submitted order.
 *
 * Drag-to-order rather than tap-to-select, mirroring `RippleBottomOrderModal`
 * above, because one gesture has to express both decisions CR asks for here:
 * which cards take which position (CR 608.2d) and how the 2+ cards landing in
 * a single position are arranged (CR 401.4). A degenerate `top_count` of 0 or
 * `cards.length` is a normal, expected prompt — the partition is forced but
 * the order still isn't.
 *
 * Drag is not the ONLY way to reorder: each card carries focusable
 * move-earlier / move-later buttons (also driven by Left/Right arrow keys
 * while a card's row has focus), so a keyboard-only player can reach every
 * arrangement — including moving a card across the top/bottom boundary to pick
 * a different partition — without a pointer.
 *
 * `data.scope` narrows what the controls may express: an `order_only` prompt
 * belongs to the library's OWNER, whose CR 401.4 choice is the order WITHIN
 * each already-settled pile, so moves that would cross the boundary are
 * disabled rather than submitted and rejected. The engine is still the
 * authority — this only keeps the UI from offering an illegal action.
 *
 * No game logic here: `cards`, `top_count`, `bottom_count` and `scope` are
 * exactly what the engine resolved and parked, the split point is rendered
 * from the engine-supplied `top_count`, and nothing about the outcome is
 * computed client-side.
 *
 * Selection state is seeded from `data.cards` at mount. `CardChoiceModal`
 * passes a prompt-identity `key` derived from the pile so React REMOUNTS this
 * component between two consecutive split prompts; without it a second prompt
 * would re-render with new props while holding the first prompt's stale ids,
 * leaving Confirm enabled with a payload the engine then rejects.
 */
export function DigRestSplitModal({ data }: { data: DigRestSplitChoice["data"] }) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const destination = useGameStore((s) => s.gameState?.derived?.arrangement_destination);
  const graveyard = destination === "Graveyard";
  const arrivalNames = useGameStore((s) => s.gameState?.derived?.graveyard_arrangement_names);
  const hoverProps = useInspectHoverProps();
  const scrollRef = useHorizontalScroll<HTMLDivElement>({ drag: false });


  // CR 401.4: an `order_only` prompt may reorder within a pile but must not
  // move a card across the top/bottom boundary — that partition belongs to
  // another player and is already spent.
  const boundaryIsLocked = data.scope === "order_only";
  const allowMove = useCallback(
    (from: number, to: number) =>
      !boundaryIsLocked || from < data.top_count === to < data.top_count,
    [boundaryIsLocked, data.top_count],
  );
  const { order, setOrder, move, canMove } = useReorderList(data.cards, allowMove);
  const handleConfirm = useCallback(() => {
    dispatch({ type: "SelectCards", data: { cards: order } });
  }, [dispatch, order]);
  // CR 401.4: the same boundary the move buttons enforce, applied to DRAG.
  // A drag hands back a whole permutation rather than a (from, to) pair, so
  // the check is on the RESULT: during `order_only` the leading `top_count`
  // entries must still name the same SET the engine settled, which is exactly
  // the engine-side rule in `validate_dig_rest_split_selection`. A drag across
  // the boundary is dropped, leaving the pile where it was.
  //
  // The engine already rejects a boundary-crossing submission, so this is UX
  // only — it stops the player from ASSEMBLING an arrangement that could only
  // be refused, instead of letting them build one and bounce off Confirm.
  const handleReorder = useCallback(
    (next: ObjectId[]) => {
      if (!boundaryIsLocked) {
        setOrder(next);
        return;
      }
      const settledTop = new Set(data.cards.slice(0, data.top_count));
      const proposedTop = next.slice(0, data.top_count);
      if (proposedTop.some((id) => !settledTop.has(id))) {
        // Commit the unchanged arrangement to release Framer's reorder guard.
        setOrder([...order]);
        return;
      }
      setOrder(next);
    },
    [boundaryIsLocked, data.cards, data.top_count, order, setOrder],
  );

  if (!objects) return null;

  return (
    <ChoiceOverlay
      title={t(graveyard ? "cardChoice.dig.titleGraveyardOrder" : "cardChoice.dig.titleSplit")}
      subtitle={graveyard
        ? t("cardChoice.dig.hintGraveyardOrder")
        : t("cardChoice.dig.subtitleSplit", {
          count: data.top_count,
          remaining: data.bottom_count,
        })}
      maxWidthClassName="max-w-[38rem] sm:max-w-[48rem] lg:max-w-[58rem]"
      footer={<ConfirmButton onClick={handleConfirm} />}
    >
      <div ref={scrollRef} className="flex min-h-0 flex-1 overflow-x-auto">
        <Reorder.Group
          as="div"
          axis="x"
          values={order}
          onReorder={handleReorder}
          layoutScroll
          className="mx-auto flex w-max items-center gap-2 px-1 py-2 lg:gap-3"
        >
          {order.map((id, index) => {
            const obj = objects[id];
            if (!obj) return null;
            const arrivalName = arrivalNames?.[id];
            const goesOnTop = index < data.top_count;
            return (
              <ReorderCardItem
                key={id}
                id={id}
                index={index}
                cardName={arrivalName ?? obj.name}
                move={move}
                canMove={canMove}
              >
                <div
                  className={`relative rounded-lg ring-2 transition ${
                    goesOnTop ? "ring-emerald-400/80" : "ring-slate-400/60"
                  }`}
                  {...hoverProps(id)}
                >
                  <CardImage
                    {...objectImageProps(obj)}
                    {...(arrivalName ? { cardName: arrivalName } : {})}
                    size="normal"
                    className={CHOICE_CARD_IMAGE_CLASS}
                  />
                  <div className="absolute inset-x-0 bottom-1 flex justify-center">
                    <span
                      className={`rounded-full px-3 py-1 text-xs font-bold text-white ${
                        goesOnTop ? "bg-emerald-500/90" : "bg-slate-600/90"
                      }`}
                    >
                      {graveyard
                        ? t("cardChoice.badges.graveyard")
                        : goesOnTop
                        ? t("cardChoice.dig.badgeTop", { order: index + 1 })
                        : t("cardChoice.dig.badgeBottom")}
                    </span>
                  </div>
                </div>
              </ReorderCardItem>
            );
          })}
        </Reorder.Group>
      </div>
      {!graveyard && (
        <p className="mt-1 shrink-0 text-center text-xs text-slate-400">
          {boundaryIsLocked
            ? t("cardChoice.dig.hintSplitOrderOnly")
            : t("cardChoice.dig.hintSplit")}
        </p>
      )}
    </ChoiceOverlay>
  );
}

export function RevealModal({ data }: { data: RevealChoice["data"] }) {
  const source = useGameStore((s) => s.gameState?.derived?.choice_source);
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();
  const [selected, setSelected] = useState<ObjectId[]>([]);
  const isOptional = data.optional === true;
  // Engine-published cardinality: `null` = any number (CR 107.1c), otherwise
  // the exact count a selection must hold (one when omitted).
  const exactCount =
    data.cardinality === "AnyNumber" ? null : (data.cardinality?.Exactly.count ?? 1);
  const isAnyNumber = exactCount === null;
  // CR 701.20a: the hand's owner picks which cards to reveal; nothing is shown yet.
  const selectsCardsToReveal = data.purpose === "SelectCardsToReveal";
  const canConfirm = exactCount === null || selected.length === exactCount;

  const handleConfirm = useCallback(() => {
    dispatch({
      type: "SelectCards",
      data: { cards: selected },
    });
  }, [dispatch, selected]);

  const handleDecline = useCallback(() => {
    dispatch({
      type: "SelectCards",
      data: { cards: [] },
    });
  }, [dispatch]);

  const toggleSelect = useCallback(
    (id: ObjectId) => {
      setSelected((prev) => {
        if (prev.includes(id)) return prev.filter((cardId) => cardId !== id);
        if (exactCount === 1) return [id];
        if (exactCount !== null && prev.length >= exactCount) return prev;
        return [...prev, id];
      });
    },
    [exactCount],
  );

  if (!objects) return null;

  return (
    <ChoiceOverlay
      source={source}
      title={
        isOptional || isAnyNumber || selectsCardsToReveal
          ? t("cardChoice.reveal.titleReveal")
          : t("cardChoice.reveal.titleOpponentHand")
      }
      subtitle={
        isAnyNumber
          ? t("cardChoice.reveal.subtitleRevealAnyNumber")
          : selectsCardsToReveal
            ? t("cardChoice.reveal.subtitleRevealCount", { count: exactCount })
            : isOptional
              ? t("cardChoice.reveal.subtitleReveal")
              : exactCount === 1
                ? t("cardChoice.reveal.subtitleChoose")
                : t("cardChoice.reveal.subtitleChooseCount", { count: exactCount })
      }
      footer={
        // Two 320px buttons are wider than the 576px a short screen's footer keeps clear of the
        // peek tab (`ChoiceOverlay`), so there they share that width.
        <div className="flex gap-2 max-lg:[@media(max-height:499px)]:mx-auto max-lg:[@media(max-height:499px)]:w-full max-lg:[@media(max-height:499px)]:max-w-xl max-lg:[@media(max-height:499px)]:[&>*]:shrink">
          {isOptional && <ConfirmButton onClick={handleDecline} label={t("cardChoice.buttons.decline")} />}
          <ConfirmButton onClick={handleConfirm} disabled={!canConfirm} />
        </div>
      }
    >
      <ScrollableCardStrip>
        {data.cards.map((id, index) => {
          const obj = objects[id];
          if (!obj) return null;
          const isSelected = selected.includes(id);
          return (
            <motion.button
              key={id}
              className={`relative rounded-lg transition ${
                isSelected
                  ? "z-10 ring-2 ring-emerald-400/80"
                  : "hover:shadow-[0_0_16px_rgba(200,200,255,0.3)]"
              }`}
              initial={{ opacity: 0, y: 60, scale: 0.85 }}
              animate={{ opacity: isSelected ? 1 : 0.7, y: 0, scale: 1 }}
              transition={{ delay: 0.1 + index * 0.08, duration: 0.35 }}
              whileHover={{ scale: 1.05, y: -6 }}
              onClick={() => toggleSelect(id)}
              {...hoverProps(id)}
            >
              <CardImage
                {...objectImageProps(obj)}
                size="normal"
                className={CHOICE_CARD_IMAGE_CLASS}
              />
              {isSelected && (
                <div className="absolute inset-0 flex items-center justify-center rounded-lg bg-emerald-500/20">
                  <span className="rounded-full bg-emerald-500/90 px-3 py-1 text-xs font-bold text-white">
                    {t("cardChoice.badges.choose")}
                  </span>
                </div>
              )}
            </motion.button>
          );
        })}
      </ScrollableCardStrip>
    </ChoiceOverlay>
  );
}
