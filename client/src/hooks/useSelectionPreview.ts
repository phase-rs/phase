import { useEffect, useRef, useState } from "react";

import type {
  InteractionChoiceId,
  InteractionId,
  InteractionPreview,
  InteractionPreviewRequest,
  PreviewRequestId,
  ViewerInteraction,
} from "../adapter/generated/interaction";
import type { ObjectId } from "../adapter/types.ts";
import { previewInteractionResponse } from "../game/dispatch.ts";
import { useGameStore } from "../stores/gameStore.ts";

/**
 * The choice ids the engine published for the selected objects, in a stable order, or `null`
 * when there is nothing to ask: no interaction id, no `select` opportunity with that id, or a
 * selected object the engine published no candidate for (it would reject an unknown choice).
 * This relays engine-published identity (each candidate's object surface reference); it decides
 * nothing about whether the selection is legal.
 */
function selectedChoiceIds(
  interaction: ViewerInteraction | null,
  interactionId: InteractionId | null,
  selected: ReadonlySet<ObjectId>,
): InteractionChoiceId[] | null {
  if (interactionId === null) return null;
  const opportunity = interaction?.opportunities.find(
    (candidate) => candidate.interactionId === interactionId,
  );
  if (opportunity?.response.type !== "schema") return null;
  if (opportunity.response.data.spec.type !== "select") return null;
  const choiceByObject = new Map<string, InteractionChoiceId>();
  for (const choice of opportunity.response.data.candidates) {
    for (const surface of choice.surfaces) {
      if (surface.type === "object" && !choiceByObject.has(surface.data.reference)) {
        choiceByObject.set(surface.data.reference, choice.id);
      }
    }
  }
  const choiceIds: InteractionChoiceId[] = [];
  for (const objectId of selected) {
    const choiceId = choiceByObject.get(String(objectId));
    if (choiceId === undefined) return null;
    choiceIds.push(choiceId);
  }
  return choiceIds.sort();
}

/**
 * Whether the engine would accept the current selection as the answer to the `select`
 * interaction `interactionId`, read from the engine's interaction preview. `true` only for a
 * current answer the engine marked confirmable; every other state (no interaction id, an
 * unmapped selected object, a request in flight, a transport without preview, a rejection, a
 * failure, an answer for an earlier selection, prompt, board, takeback vote or pause, including during the
 * render before the effect that clears it) is `false`, so a confirm control fed by
 * it is never enabled on the client's own judgement. Pass `null` to switch the hook off.
 */
export function useSelectionPreview(
  interactionId: InteractionId | null,
  selected: ReadonlySet<ObjectId>,
): boolean {
  const interaction = useGameStore((s) => s.viewerInteraction);
  const epoch = useGameStore((s) => s.engineCommitEpoch);
  const previewRetry = useGameStore((s) => s.previewRetryCount);
  // The answer is stored WITH the request key that produced it, so a render whose key has moved
  // on never reads it (the effect that clears it runs only after that render has committed).
  const [stored, setStored] = useState<{ key: string; preview: InteractionPreview } | null>(null);
  const latest = useRef<PreviewRequestId | null>(null);
  const minted = useRef(0);

  const choiceIds = selectedChoiceIds(interaction, interactionId, selected);
  // Prompt identity + board identity + selection identity, as primitives. The commit epoch is
  // part of it because the seam answers `null` for a request an engine commit overtook; a
  // later commit must ask again rather than leave that empty answer standing. The retry
  // count is part of it because the transport refuses a preview while a takeback vote is open or
  // the game is paused for an absent seat, and publishes no board when either ends without a
  // change; the same selection must be asked again once the refusal has cleared.
  const requestKey =
    interactionId !== null && choiceIds !== null
      ? [interactionId, String(epoch), String(previewRetry), choiceIds.join(",")].join("|")
      : null;

  useEffect(() => {
    // Load-bearing rather than cosmetic: the resolve guard below compares against the ANSWER's
    // echoed id, which a null answer does not carry, so this leading clear is the only thing that
    // drops a previous answer when no answer comes back.
    setStored(null);
    if (requestKey === null || interactionId === null || choiceIds === null) return;
    minted.current += 1;
    const requestId = `${interactionId}.p${minted.current}` as PreviewRequestId;
    latest.current = requestId;
    const request: InteractionPreviewRequest = {
      requestId,
      interactionId,
      response: { type: "select", data: { choiceIds } },
    };
    void previewInteractionResponse(request)
      .then((preview) => {
        if (preview !== null && latest.current === preview.requestId) {
          setStored({ key: requestKey, preview });
        }
      })
      .catch(() => {
        if (latest.current === requestId) setStored(null);
      });
    return () => {
      // A resolve after the key moved on (or after unmount) answers a request nobody asks now.
      latest.current = null;
    };
    // The request key IS the dependency: it holds the primitives the request is built from, and
    // the selection Set and interaction objects are rebuilt on renders that change neither.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [requestKey]);

  return (
    stored !== null
    && stored.key === requestKey
    && stored.preview.status.type === "confirmable"
    && stored.preview.progress.confirmable
  );
}
