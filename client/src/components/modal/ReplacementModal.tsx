import { useCallback, useEffect, useState } from "react";
import { Trans, useTranslation } from "react-i18next";

import type { InteractionChoiceId, ViewerInteraction } from "../../adapter/generated/interaction";
import type { AutoMayChoice, ChoicePresentation, ReplacementCandidateSummary } from "../../adapter/types.ts";
import { dispatchInteraction } from "../../game/dispatch.ts";
import { useGameDispatch } from "../../hooks/useGameDispatch.ts";
import { useInspectHoverProps } from "../../hooks/useInspectHoverProps.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { renderDescription } from "../../utils/description.ts";
import { RichLabel } from "../mana/RichLabel.tsx";
import { SHORT_LANDSCAPE_QUERY } from "../../constants/ui.ts";
import { useMediaQuery } from "../../hooks/useMediaQuery.ts";
import { ChoiceModal } from "./ChoiceModal.tsx";
import { DialogShell } from "./DialogShell.tsx";
import { DamageDestination, DamageRowLabel } from "./DistributeAmongModal.tsx";
import { ReorderRow, ReorderRowList } from "./reorder/ReorderRowList";
import { useReorderList } from "./reorder/useReorderList";

const EMPTY_CANDIDATES: ReplacementCandidateSummary[] = [];

// Exact choices may be sorted independently of the displayed summaries.
// Bind each button to the issued option index and keep its original slot.
function damageBatchChoices(viewer: ViewerInteraction | null) {
  if (!viewer?.canSubmit || viewer.waitingForKind.code !== "choose") return null;
  for (const { interactionId, response } of viewer.opportunities) {
    if (response.type !== "exactChoices") continue;
    const byIndex = new Map<string, InteractionChoiceId>();
    for (const { id, status, surfaces } of response.data.choices) {
      if (status.type !== "available" || !surfaces.some(
        (s) => s.type === "action" && s.data.code === "chooseReplacement",
      )) continue;
      const index = surfaces.find((s) => s.type === "value" && s.data.role === "optionIndex");
      if (index?.type === "value") byIndex.set(index.data.value, id);
    }
    if (byIndex.size) return { interactionId, byIndex };
  }
  return null;
}

/**
 * CR 616.1 / CR 614: Surfaced when the local player must apply an optional
 * replacement effect ("you may"), choose between alternative destinations, or
 * order two-or-more competing replacements. The engine owns all logic and
 * provides one {@link ReplacementCandidateSummary} per option plus a `kind`
 * discriminator. A damage batch binds the next operation to an opaque choice.
 * Other prompts use the chosen index or the player's permutation. The prompt
 * shape is never inferred from label text.
 *
 * CR 616.1e/f — why ordering needs its own presentation: the engine applies the
 * selected candidate, then re-prompts for whatever is still applicable, so the
 * effect applied LAST is the one whose write survives. Rendering the candidates
 * as plain "pick one" buttons made outcome-worded labels ("Enters untapped")
 * state the opposite of the result, because picking one applied it FIRST and
 * let the other overwrite it. The ordering list shows the whole sequence with
 * explicit applied-first/applied-last framing instead.
 */
export function ReplacementModal() {
  const derived = useGameStore((s) => s.gameState?.derived);
  const presentation = derived?.choice_presentation;
  const opportunity = useGameStore((s) => s.viewerInteraction?.opportunities[0]?.interactionId);
  const occurrence = presentation?.interaction_id ?? opportunity ?? derived?.waiting_for_identity;
  return <ReplacementDecision key={occurrence} presentation={presentation} />;
}

const replacementIndex = { Accept: 0, Decline: 1 } satisfies Record<AutoMayChoice["type"], number>;

function ReplacementDecision({ presentation }: { presentation?: ChoicePresentation }) {
  const landscape = useMediaQuery(SHORT_LANDSCAPE_QUERY);
  const { t } = useTranslation("game");
  const waitingFor = useGameStore((s) => s.waitingFor);
  const viewer = useGameStore((s) => s.viewerInteraction);
  const dispatch = useGameDispatch();
  const hoverProps = useInspectHoverProps();

  const isReplacementChoice = waitingFor?.type === "ReplacementChoice";
  const candidateCount = isReplacementChoice
    ? waitingFor.data.candidate_count
    : 0;
  const candidates: ReplacementCandidateSummary[] = isReplacementChoice
    ? (waitingFor.data.candidates ?? EMPTY_CANDIDATES)
    : EMPTY_CANDIDATES;
  // CR 616.1: only a distinct multi-candidate set is an ordering decision. The
  // engine defaults to `Order`; an accept/decline or destination pick is never
  // sortable. A 1-candidate prompt has no order to choose.
  const kindType =
    waitingFor?.type === "ReplacementChoice"
      ? (waitingFor.data.kind?.type ?? "Order")
      : "Order";
  const isOrdering = kindType === "Order" && candidateCount > 1;
  // CR 616.1f: engine-computed — does the last-applied candidate alone decide
  // the outcome? Absent (legacy/unknown) means "don't claim a winner".
  const lastAppliedDecides =
    waitingFor?.type === "ReplacementChoice"
      ? (waitingFor.data.last_applied_decides ?? false)
      : false;

  // Local UI state: the chosen permutation (indices into `candidates`).
  // Identity to start; reset on every new prompt because successive CR 616.1f
  // rounds can carry the same candidate count.
  const rememberAvailable = isReplacementChoice && kindType !== "DamageBatch"
    && waitingFor.data.remember_identity !== undefined;
  const [remember, setRemember] = useState(false);
  const { order, setOrder, move } = useReorderList(() => Array.from({ length: candidateCount }, (_, i) => i));
  // Reset on a genuinely NEW prompt, keyed on stable CONTENT rather than array
  // identity. `candidates` is a fresh array on every engine snapshot commit, so
  // depending on it would blow away an in-progress reorder whenever any
  // unrelated state pushed — the user would watch their arrangement snap back
  // mid-drag. Successive CR 616.1f rounds change the candidate set, so the
  // identity key changes and the reset still fires when it should.
  const promptKey = isReplacementChoice
    ? `${JSON.stringify(waitingFor.data.remember_identity)}|${kindType}|${rememberAvailable}|${candidateCount}|${candidates.map((c) => `${c.source_id}:${c.description}`).join("|")}`
    : "";
  useEffect(() => {
    setOrder(Array.from({ length: candidateCount }, (_, i) => i));
    setRemember(false);
  }, [candidateCount, promptKey, setOrder]);

  const handleChoose = useCallback(
    (index: number) => {
      dispatch(remember && rememberAvailable
        ? { type: "ChooseReplacementAndRemember", data: { choice: kindType === "Order"
          ? { type: "Order", data: { order: [index] } }
          : { type: "Optional", data: { index } } } }
        : { type: "ChooseReplacement", data: { index } });
    },
    [dispatch, kindType, remember, rememberAvailable],
  );

  // CR 616.1f: submit only the first entry. The engine applies it and re-prompts
  // with whatever remains applicable — which may legitimately differ from this
  // plan (CR 616.2: applying one effect can add or remove others, as with a
  // copy effect that strips the enters-tapped ability). Sending the whole
  // permutation blind would be wrong for those classes.
  const handleConfirmOrder = useCallback(() => {
    const first = order[0];
    if (first === undefined) return;
    dispatch(remember && rememberAvailable
      ? { type: "ChooseReplacementAndRemember", data: { choice: { type: "Order", data: { order } } } }
      : { type: "ChooseReplacement", data: { index: first } });
  }, [dispatch, order, remember, rememberAvailable]);

  const rememberControl = rememberAvailable ? (
    <label className="mt-3 flex cursor-pointer items-center gap-2 text-sm text-white/80">
      <input type="checkbox" checked={remember} onChange={(event) => setRemember(event.target.checked)} />
      {t("replacement.remember")}
    </label>
  ) : null;

  if (!isReplacementChoice || candidateCount === 0) return null;

  const question = presentation?.question;
  const source = presentation?.source;
  if (kindType === "OptionalBranch" && presentation && source &&
      (question?.type === "PayLifeForEntry" || question?.type === "DiscardLandForEntry") &&
      presentation.outcomes.every(({ label }) => label.type === question.type)) {
    const name = source.name;
    const title = question.type === "PayLifeForEntry"
      ? question.entry === "Untapped"
        ? t("entryPayment.payToEnter", { name, amount: question.amount })
        : t("entryPayment.payQuestion", { amount: question.amount })
      : question.destination === "Battlefield"
        ? t("entryPayment.discardToEnter", { name })
        : t("entryPayment.discardQuestion", { name });
    return (
      <ChoiceModal
        title={title}
        header={{ sourceName: name }}
        suppressHeldKeyRepeat
        previewCardName={source.object_id == null ? undefined : name}
        previewObjectId={source.object_id ?? undefined}
        layout={landscape ? "columns" : "stacked"}
        defaultOptionId={presentation.default_answer?.type}
        trapFocus={presentation.default_answer != null}
        options={presentation.outcomes.map(({ answer, label, tone }) => {
          const id = answer.type;
          if (label.type === "PayLifeForEntry") {
            const action = id === "Accept"
              ? t("entryPayment.pay", { amount: label.amount })
              : t("entryPayment.decline");
            const text = label.entry === "Tapped" ? t("entryPayment.tapped", { action })
              : label.entry === "Untapped" ? t("entryPayment.untapped", { action }) : action;
            const description = label.life == null ? undefined
              : id === "Accept" ? t("entryPayment.change", label.life)
              : t("entryPayment.unchanged", { before: label.life.before });
            return { id, label: text, description, tone };
          }
          return {
            id, tone,
            label: id === "Accept" ? t("entryPayment.discard")
              : label.type === "DiscardLandForEntry" && label.destination === "Graveyard"
                ? t("entryPayment.graveyard", { name }) : t("entryPayment.keep"),
          };
        })}
        onChoose={(id) => {
          if (id === "Accept" || id === "Decline") handleChoose(replacementIndex[id]);
        }}
      />
    );
  }

  const indices = Array.from({ length: candidateCount }, (_, i) => i);
  const labelFor = (index: number) => {
    const candidate = candidates[index];
    if (!candidate?.description) {
      return t("replacement.candidateFallback", { number: index + 1 });
    }
    return candidate.source_name
      ? renderDescription(candidate.description, candidate.source_name)
      : candidate.description;
  };

  if (!isOrdering) {
    // CR 616.1f: each batch choice applies one operation before rediscovery.
    const isBatch = kindType === "DamageBatch";
    const batch = isBatch ? damageBatchChoices(viewer) : null;
    if (isBatch && !batch) return null;
    return (
      <DialogShell
        key={batch?.interactionId}
        eyebrow={t("replacement.eyebrow")}
        title={t("replacement.title")}
        subtitle={t(isBatch ? "damageReplacement.chooseNext" : "replacement.chooseSubtitle")}
        size="md"
      >
        <div className="px-3 py-3 lg:px-5 lg:py-5">
          <div className="flex flex-col gap-2">
            {indices.map((index) => {
              const candidate = candidates[index];
              const choiceId = batch?.byIndex.get(String(index));
              const damage = candidate?.damage;
              return (
                <button
                  key={index}
                  disabled={isBatch && (!choiceId || !damage)}
                  onClick={() => {
                    if (!isBatch) return handleChoose(index);
                    if (!batch || !choiceId || !damage) return;
                    void dispatchInteraction({
                      interactionId: batch.interactionId,
                      response: { type: "choose", data: { choiceId } },
                    }).catch(() => undefined);
                  }}
                  {...(candidate?.source_id ? hoverProps(candidate.source_id) : {})}
                  className="min-h-11 rounded-[16px] border border-white/8 bg-white/5 px-4 py-3 text-left transition hover:bg-white/8 hover:ring-1 hover:ring-cyan-400/40 disabled:opacity-50"
                >
                  <span className="block font-semibold text-white">
                    <RichLabel text={labelFor(index)} size="sm" />
                  </span>
                  {candidate?.source_name && (
                    <span className="mt-0.5 block text-xs text-white/60">
                      {isBatch && candidate.source_id
                        ? t("damageReplacement.object", { name: candidate.source_name, id: candidate.source_id })
                        : candidate.source_name}
                    </span>
                  )}
                  {damage && (
                    <span className="mt-2 block space-y-2">
                      {damage.destination && <DamageDestination destination={damage.destination} />}
                      {damage.rows.map((row) => <DamageRowLabel key={row.occurrence} row={row} />)}
                    </span>
                  )}
                </button>
              );
            })}
          </div>
          {rememberControl}
        </div>
      </DialogShell>
    );
  }

  // CR 616.1f: name a concrete winning result ONLY when the engine says the
  // last-applied effect decides the outcome. That holds for whole-field
  // overwrites (the enters-tapped class) but NOT for compositional collisions
  // — a damage doubler ordered against a damage adder has both effects apply,
  // so there is no winner to name and the order changes the arithmetic instead.
  // The engine owns this distinction; never infer it from the candidate labels.
  const winningLabel = lastAppliedDecides
    ? labelFor(order[order.length - 1] ?? 0)
    : null;

  return (
    <DialogShell
      eyebrow={t("replacement.eyebrow")}
      title={t("replacement.title")}
      subtitle={
        lastAppliedDecides
          ? t("replacement.orderSubtitle")
          : t("replacement.orderSubtitleComposing")
      }
      size="md"
      footer={
        <button
          type="button"
          onClick={handleConfirmOrder}
          className="min-h-11 rounded-[16px] bg-cyan-500/80 px-5 py-3 font-semibold text-white transition hover:bg-cyan-500"
        >
          {t("replacement.confirmOrder")}
        </button>
      }
    >
      <div className="px-3 py-3 lg:px-5 lg:py-5">
        <div className="mb-2 text-xs uppercase tracking-wide text-white/50">
          {lastAppliedDecides
            ? t("replacement.appliedFirst")
            : t("replacement.appliedEarlier")}
        </div>
        <ReorderRowList order={order} onReorder={setOrder}>
          {order.map((candidateIndex, position) => {
            const candidate = candidates[candidateIndex];
            const label = labelFor(candidateIndex);
            return (
              <ReorderRow
                key={candidateIndex}
                value={candidateIndex}
                label={label}
                position={position}
                total={order.length}
                onMove={move}
                hoverProps={candidate ? hoverProps(candidate.source_id) : undefined}
              >
                <div className="font-semibold text-white">
                  <RichLabel text={label} size="sm" />
                </div>
                {candidate?.source_name && (
                  <div className="mt-0.5 text-xs text-white/60">
                    {candidate.source_name}
                  </div>
                )}
              </ReorderRow>
            );
          })}
        </ReorderRowList>
        <div className="mt-2 text-xs uppercase tracking-wide text-cyan-300/80">
          {lastAppliedDecides
            ? t("replacement.appliedLast")
            : t("replacement.appliedLater")}
        </div>
        {/* State the concrete outcome so the player never has to infer it from
            the ordering semantics — but only when one effect actually wins. */}
        {winningLabel !== null ? (
          <div className="mt-3 rounded-[12px] border border-cyan-400/20 bg-cyan-400/5 px-3 py-2 text-sm font-semibold text-cyan-200">
            <RichLabel
              text={t("replacement.resultLabel", { outcome: winningLabel })}
              size="sm"
            />
          </div>
        ) : (
          <div className="mt-3 rounded-[12px] border border-white/10 bg-white/5 px-3 py-2 text-sm text-white/70">
            {t("replacement.composesNote")}
          </div>
        )}
        {rememberControl}
        <p className="mt-2 text-center text-xs text-white/40">
          {/* The hint shows the grip's glyph, which a screen reader would read
              out as a braille pattern, so it is hidden there as on the grip. */}
          <Trans
            t={t}
            i18nKey="replacement.dragHint"
            components={{ grip: <span aria-hidden /> }}
          />
        </p>
      </div>
    </DialogShell>
  );
}
