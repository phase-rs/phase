import { useCallback, useState } from "react";
import { useTranslation } from "react-i18next";
import { motion } from "framer-motion";

import { useGameStore } from "../../stores/gameStore.ts";
import { CancelButton, ChoiceOverlay, ConfirmButton } from "./ChoiceOverlay.tsx";
import { useGameDispatch } from "../../hooks/useGameDispatch.ts";
import { getPlayerDisplayName } from "../../stores/multiplayerStore.ts";
import type { WaitingFor } from "../../adapter/types.ts";

type VoteChoice = Extract<WaitingFor, { type: "VoteChoice" }>;

/**
 * CR 701.38a/b: Council's-dilemma vote prompt. The engine collects one ballot
 * per vote; this modal renders the canonical choice list using the original-case
 * `data.option_labels` for display.
 *
 * Object and player ballots use candidate indices. Named ballots use option words.
 *
 * `data.actor` describes who submits the choice; `data.player` is the SUBJECT
 * being voted-for/labeled.
 *   - `{ type: "SubjectActs" }`: classic Council's-dilemma (the subject votes
 *     for themselves).
 *   - `{ type: "Delegated", data: <controller> }`: Battlebond friend-or-foe
 *     (no explicit CR section) — the controller labels each player one-by-one.
 * Labeling mode is `data.actor.type === "Delegated"`.
 *
 * Display layer only — `remaining_votes`, the running tally, and the queued
 * voter list all come straight from the engine's `WaitingFor::VoteChoice`. For
 * secret votes the engine delivers zeroed tallies, so the running-tally badge
 * is naturally hidden.
 */
export function VoteChoiceModal({ data }: { data: VoteChoice["data"] }) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const decline = useGameStore((s) =>
    s.legalActions.find((action) => action.type === "DecideOptionalEffect" && !action.data.accept),
  );
  const [selected, setSelected] = useState<number | null>(null);
  const subjectName = getPlayerDisplayName(data.player, undefined, "seat");
  const playerNames = (data.candidate_players ?? []).map((seat) =>
    getPlayerDisplayName(seat, undefined, "seat"),
  );
  // Two players can share a name, such as two AI players of one difficulty.
  const playerLabel = (index: number, seat: number) => {
    const name = playerNames[index];
    return playerNames.indexOf(name) === playerNames.lastIndexOf(name)
      ? name
      : `${name} · ${t("player.seat", { seat: seat + 1 })}`;
  };
  const isCandidateVote = data.candidate_objects.length > 0 || !!data.candidate_players?.length;
  // The engine names the candidates that can no longer be voted for.
  const isWithdrawn = (index: number) => data.withdrawn_candidates?.includes(index) ?? false;

  const handleConfirm = useCallback(() => {
    if (selected === null) return;
    if (isCandidateVote) {
      dispatch({ type: "SubmitVoteCandidate", data: { candidate_index: selected } });
    } else {
      const choice = data.options[selected];
      if (choice !== undefined) {
        dispatch({ type: "ChooseOption", data: { choice } });
      }
    }
    setSelected(null);
  }, [dispatch, selected, isCandidateVote, data.options]);

  const isLabelingMode = data.actor.type === "Delegated";
  const title = isLabelingMode ? t("voteChoice.titleLabel") : t("voteChoice.titleVote");
  const subtitle = isLabelingMode
    ? t("voteChoice.subtitleLabel", { name: subjectName })
    : data.remaining_votes > 1
      ? t("voteChoice.subtitleVoteRemaining", { count: data.remaining_votes })
      : t("voteChoice.subtitleVote");

  return (
    <ChoiceOverlay
      title={title}
      subtitle={subtitle}
      widthClassName="w-fit max-w-full"
      maxWidthClassName="max-w-3xl"
      footer={
        <>
          {decline && (
            <CancelButton
              label={t("voteChoice.doneVoting")}
              onClick={() => {
                setSelected(null);
                dispatch(decline);
              }}
            />
          )}
          <ConfirmButton onClick={handleConfirm} disabled={selected === null || isWithdrawn(selected)} />
        </>
      }
    >
      <div className="mx-auto mb-4 flex w-fit max-w-3xl flex-wrap items-center justify-center gap-3 sm:mb-6">
        {data.options.map((option, index) => {
          const seat = data.candidate_players?.[index];
          const label = seat === undefined
            ? data.option_labels[index] ?? option
            : playerLabel(index, seat);
          const tally = data.tallies[index] ?? 0;
          const isSelected = selected === index;
          return (
            <motion.button
              key={index}
              disabled={isWithdrawn(index)}
              className={`min-h-11 rounded-lg border-2 px-4 py-3 text-sm font-semibold transition disabled:cursor-not-allowed disabled:opacity-40 sm:px-5 sm:text-base ${
                isSelected
                  ? "border-emerald-400 bg-emerald-500/30 text-white"
                  : "border-gray-600 bg-gray-800/80 text-gray-300 hover:border-gray-400 hover:text-white"
              }`}
              initial={{ opacity: 0, y: 20, scale: 0.95 }}
              animate={{ opacity: 1, y: 0, scale: 1 }}
              transition={{ delay: 0.05 + index * 0.03, duration: 0.25 }}
              whileHover={{ scale: 1.05 }}
              onClick={() => setSelected(isSelected ? null : index)}
            >
              {label}
              {tally > 0 ? (
                <span className="ml-2 rounded bg-black/30 px-2 py-0.5 text-xs">
                  {tally}
                </span>
              ) : null}
            </motion.button>
          );
        })}
      </div>
    </ChoiceOverlay>
  );
}
