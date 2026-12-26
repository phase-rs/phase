import { useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";

import { usePreviewDismiss } from "../../hooks/usePreviewDismiss.ts";
import { cardImageLookup } from "../../services/cardImageLookup.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { isOpenlyNamed, namedOtherFace, shouldRenderCardBack } from "../../viewmodel/cardProps.ts";
import { faceDownMarkerName } from "./faceDownMarker.ts";
import { CardPreview } from "./CardPreview.tsx";

/**
 * In-game wrapper around <CardPreview> that owns the hover-frequency uiStore
 * subscriptions (inspectedObjectId / inspectedFaceName / isDragging / shiftHeld)
 * and resolves the inspected object's display names from game state.
 *
 * Isolating these subscriptions in a leaf keeps GamePageContent from
 * re-rendering — and cascading into the entire battlefield + Framer Motion
 * layout machinery — on every card hover. The deck-builder/draft call sites
 * pass `cardName` to <CardPreview> directly; only the in-game preview derives
 * it from the inspected game object, which is what this component does.
 */
export function GameCardPreview() {
  const { t } = useTranslation("game");
  // Lives here (not in GamePageContent) so its inspectedObjectId/previewSticky
  // subscriptions don't re-render the whole page on every hover. This component
  // is always mounted, so the dismiss listeners run for the game's full life.
  usePreviewDismiss();

  const inspectedObjectId = useUiStore((s) => s.inspectedObjectId);
  const inspectedCardName = useUiStore((s) => s.inspectedCardName);
  const backCatalogName = useGameStore((s) => inspectedCardName == null
    ? undefined
    : s.gameState?.derived?.public_pile_back_catalog_names?.[inspectedCardName]);
  const inspectedFaceName = useUiStore((s) => s.inspectedFaceName);
  const previewPlacement = useUiStore((s) => s.previewPlacement);
  const isDragging = useUiStore((s) =>
    s.isDragging || s.cardCarrySettleOwners.size > 0 || s.mobileHandGesture?.phase === "return",
  );
  const isReturningRefusal = useUiStore((s) => s.cardReturnPreviewOwners.size > 0);
  const shiftHeld = useUiStore((s) => s.shiftHeld);
  const previewSticky = useUiStore((s) => s.previewSticky);
  const touchInspection = useUiStore((s) => s.previewInput === "touch");
  const altHeld = useUiStore((s) => s.altHeld);
  // A replaced game reuses object ids, so an open inspection would carry over to
  // whatever now has the id. Close it; looking again is a new inspection. A live
  // touch gesture is left alone: its release is decided by the hand, and closing
  // here would hide the lifted card while the finger can still play it.
  const sessionGeneration = useGameStore((s) => s.gameSessionGeneration);
  const touchGestureLive = useUiStore((s) => s.mobileHandGesture != null);
  const dismissPreview = useUiStore((s) => s.dismissPreview);
  // The game an inspection began in. Taken while rendering, not in an effect, so
  // the first render of a replaced game already knows the open inspection is
  // from the old one; otherwise it would draw the new game's card for as long as
  // the closing zoom stays on screen.
  const inspectionTarget = inspectedObjectId ?? inspectedCardName;
  const inspectionRef = useRef({ target: inspectionTarget, generation: sessionGeneration });
  if (inspectionRef.current.target !== inspectionTarget) {
    inspectionRef.current = { target: inspectionTarget, generation: sessionGeneration };
  }
  const inspectionReplaced = inspectionRef.current.generation !== sessionGeneration && !touchGestureLive;
  // Every replacement also clears the store, which cancels a hover still waiting
  // out its delay, whether or not anything was open.
  const lastGenerationRef = useRef(sessionGeneration);
  useEffect(() => {
    if (lastGenerationRef.current === sessionGeneration) return;
    lastGenerationRef.current = sessionGeneration;
    if (useUiStore.getState().mobileHandGesture == null) dismissPreview();
  }, [sessionGeneration, dismissPreview]);
  const previewSource = useUiStore((s) => s.previewSource);
  // Card-preview behavior preference. In "shift" mode the preview only renders
  // while Shift is held; in "side" mode it docks to the screen edge.
  const cardPreviewMode = usePreferencesStore((s) => s.cardPreviewMode);
  // An inspection opened by a name (the game log) follows its object only while that is openly this card: the card can go into a
  // library or come back face down while the preview is up.
  const obj = useGameStore((s) => {
    const object = inspectedObjectId != null ? s.gameState?.objects[inspectedObjectId] : undefined;
    return object && (inspectedCardName == null || isOpenlyNamed(object, inspectedCardName)) ? object : null;
  });

  const promptCardName = useGameStore((s) =>
    inspectedObjectId != null
      ? s.gameState?.derived?.graveyard_arrangement_names?.[inspectedObjectId]
      : undefined,
  );

  // Suppress the preview while a card is being dragged — the drag ghost is the
  // visual feedback, and the inspected object would otherwise flash behind it.
  const arrangementName = !isDragging && !inspectionReplaced ? promptCardName : undefined;
  // An arrival's printed name is available through the prompt. Its live
  // library object still carries masked display data.
  const inspectedObj = !isDragging && !inspectionReplaced && arrangementName === undefined ? obj : null;

  // Scryfall lookups must use the front-face name (scryfall-data.json indexes
  // only front faces). When a permanent has transformed, the engine swaps
  // obj.name to the back-face name — cardImageLookup recovers the front name
  // from obj.back_face. See services/cardImageLookup.ts (issue #90).
  const inspectedLookup = inspectedObj ? cardImageLookup(inspectedObj) : null;
  // A face-down permanent the viewer may look at (their own morph/manifest —
  // CR 708.5): the live face is blanked per CR 708.2a, so the PREVIEW is the
  // peek — it always shows the stored real face, no matter which face name
  // the request carries (#7547). The battlefield tile keeps the cause marker.
  const inspectedPeekedFace =
    inspectedObj && !shouldRenderCardBack(inspectedObj) && inspectedObj.face_down
      ? (inspectedObj.back_face ?? null)
      : null;
  const resolvedCardName = inspectedObj && !shouldRenderCardBack(inspectedObj)
    ? inspectedPeekedFace
      ? inspectedPeekedFace.name
      : inspectedLookup?.name ?? inspectedObj.name
    : // An OPPONENT's face-down permanent previews as its cause MARKER (full
      // size, reminder text included) — the identity stays hidden; the image
      // itself resolves inside `CardPreview` from the object's cause (#7547).
      // With no marker printing (unknown cause from an older save, or the
      // Ixidron class — an effect turned it face down, CR 708.2a) the hover
      // still answers: the generic label routes `CardPreview` onto the plain
      // card back, which reveals nothing. BATTLEFIELD only — a face-down card
      // in a hidden zone (hideaway exile, issue #2889) keeps rendering no
      // preview at all: it has no public characteristics the back could stand
      // in for, and that row pins exactly this.
      (inspectedObj
        ? faceDownMarkerName(true, inspectedObj.face_down_cause)
          ?? (inspectedObj.zone === "Battlefield" ? t("card.faceDownName") : null)
        : inspectedCardName);
  // The "other" face: when viewing front, this is back_face; when viewing back,
  // this is the front. A face-down permanent has no OTHER printed face — its
  // `back_face` is the stored real face already shown by the peek.
  const inspectedOtherFaceName =
    inspectedObj?.back_face && !shouldRenderCardBack(inspectedObj) && !inspectedPeekedFace
      ? inspectedObj.back_face.name
      : null;

  // A sticky preview is an explicit request (long-press or a log card link),
  // so it must remain visible even when the hover-only Shift mode is selected.
  const previewSuppressed =
    isDragging || isReturningRefusal || inspectionReplaced
    || (cardPreviewMode === "shift" && !shiftHeld && !previewSticky);

  return (
    <CardPreview
      cardName={previewSuppressed ? null : arrangementName ?? resolvedCardName}
      // The same preview stays up when its object is no longer openly the named card; it then shows the card by its name.
      objectId={inspectedObj?.id ?? (inspectedCardName != null ? inspectedObjectId : null)}
      openedAs={inspectedCardName}
      objectGeneration={touchGestureLive ? sessionGeneration : inspectionRef.current.generation}
      backCatalogName={backCatalogName}
      backFaceName={previewSuppressed ? null : inspectedOtherFaceName}
      showsOtherFace={inspectedObj != null && namedOtherFace(inspectedObj, inspectedFaceName) != null}
      touchInspection={touchInspection}
      dockSide={cardPreviewMode === "side" || previewPlacement === "side"}
      fromDialog={previewPlacement === "side"}
      mobileLayout={
        !previewSticky && !altHeld && (previewSource === "pointerHover" || previewSource === "playerHand" || inspectedCardName != null)
          ? "hover"
          : "modal"
      }
      handSourceObjectId={
        inspectedObj?.zone === "Hand" && previewSource === "playerHand" ? inspectedObj.id : null
      }
    />
  );
}
