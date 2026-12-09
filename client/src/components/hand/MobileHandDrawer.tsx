import { CardFoilImage } from "../animation/cardVfx/CardFoilOverlay.tsx";
import { ABILITY_CHOICE_RING_CLASS, useAbilityChoiceRing } from "../card/AbilityChoiceRing.tsx";
import { memo, useCallback, useEffect, useId, useMemo, useRef } from "react";
import { AnimatePresence, motion } from "framer-motion";
import { useTranslation } from "react-i18next";

import { ManaCostPips } from "../mana/ManaCostPips.tsx";
import { spellCostDisplay } from "../../viewmodel/costLabel.ts";
import { useBackFaceSpellCost } from "../../hooks/useBackFaceSpellCost.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useCardImage } from "../../hooks/useCardImage.ts";
import { useCardHover } from "../../hooks/useCardHover.ts";
import { getCardImageSrcSetProps } from "../card/cardImageSrcSet.ts";
import { useCanActForWaitingState, usePerspectivePlayerId } from "../../hooks/usePlayerId.ts";
import { useStateDisplay } from "../../hooks/useStateDisplay.ts";
import { dispatchAction } from "../../game/dispatch.ts";
import type { CardPrinting, GameObject, ManaCost, ObjectId } from "../../adapter/types.ts";
import {
  collectObjectActions,
  resolveSingleActionDispatch,
} from "../../viewmodel/cardActionChoice.ts";
import { useCardOrganizer } from "../modal/cardChoice/useCardOrganizer.ts";
import { CardOrganizerToolbar } from "../modal/cardChoice/CardOrganizerToolbar.tsx";
import { FocusScope } from "../ui/FocusScope.tsx";
import { StormCopyBadge } from "./StormCopyBadge.tsx";

// Stable empty lookup so an undefined `objects` (pre-game) never busts the
// organizer's filter memo with a fresh `{}` each render.
const EMPTY_OBJECTS: Record<string, GameObject> = {};
const EMPTY_STORM_COUNTS: Record<string, number> = {};

interface MobileHandDrawerProps {
  interactionDisabled?: boolean;
}

export function MobileHandDrawer({ interactionDisabled = false }: MobileHandDrawerProps) {
  const { t } = useTranslation(["game", "common"]);
  const titleId = useId();
  const panelRef = useRef<HTMLDivElement>(null);
  const closeRef = useRef<HTMLButtonElement>(null);
  const isOpen = useUiStore((s) => s.mobileHandOpen);
  const setOpen = useUiStore((s) => s.setMobileHandOpen);
  const playerId = usePerspectivePlayerId();
  const player = useGameStore((s) => s.gameState?.players[playerId]);
  const objects = useGameStore((s) => s.gameState?.objects);
  const prospectiveStormCounts = useGameStore(
    (s) => s.gameState?.derived?.prospective_storm_counts ?? EMPTY_STORM_COUNTS,
  );
  const legalActionsByObject = useGameStore((s) => s.legalActionsByObject);
  const inspectObject = useUiStore((s) => s.inspectObject);
  const setPendingAbilityChoice = useUiStore((s) => s.setPendingAbilityChoice);
  const openDebugContextMenu = useUiStore((s) => s.openDebugContextMenu);

  const canActForWaitingState = useCanActForWaitingState();
  const { priorityPauseLit } = useStateDisplay();
  const hasPriority = useGameStore((s) =>
    canActForWaitingState && s.waitingFor?.type === "Priority",
  );

  const waitingForType = useGameStore((s) => s.waitingFor?.type);

  const pendingObjectId = useGameStore((s) => {
    const wf = s.waitingFor;
    if (wf?.type === "TargetSelection") return wf.data.pending_cast.object_id;
    return null;
  });

  useEffect(() => {
    if (!interactionDisabled) return;
    setOpen(false);
    if (useUiStore.getState().previewSource === "playerHand") {
      useUiStore.getState().dismissPreview();
    }
  }, [interactionDisabled, setOpen]);

  useEffect(() => {
    if (
      waitingForType === "TargetSelection"
      || waitingForType === "TriggerTargetSelection"
      || waitingForType === "ChooseXValue"
      || waitingForType === "PayAmountChoice"
    ) {
      setOpen(false);
    }
  }, [waitingForType, setOpen]);

  // FocusScope owns Escape while focus is in the drawer. The sticky card
  // preview renders outside it, so Escape from the preview's buttons still
  // needs this listener to close the drawer.
  useEffect(() => {
    if (!isOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [isOpen, setOpen]);

  const playableObjectIds = useMemo(() => {
    return new Set(Object.keys(legalActionsByObject ?? {}).map(Number));
  }, [legalActionsByObject]);

  // Display-only organizing of the player's own hand: persisted sort + ephemeral
  // hide-filter, sharing the discard grid's mechanism. The drawer is a flat grid
  // with no reorder, so every axis is safe to apply (no ReorderHand hazard).
  const handSort = usePreferencesStore((s) => s.handSort);
  const setHandSort = usePreferencesStore((s) => s.setHandSort);
  const handFilter = useUiStore((s) => s.handFilter);
  const setHandFilter = useUiStore((s) => s.setHandFilter);
  const handCardIds = useMemo(
    () => (player?.hand ?? []).filter((id) => objects?.[id] && id !== pendingObjectId),
    [player?.hand, objects, pendingObjectId],
  );
  const organizer = useCardOrganizer({
    cards: handCardIds,
    objects: objects ?? EMPTY_OBJECTS,
    playableIds: playableObjectIds,
    sort: { value: handSort, onChange: setHandSort },
    filter: { value: handFilter, onChange: setHandFilter },
  });

  // Close the drawer first so the context menu isn't rendered beneath the
  // drawer's full-screen panel; coordinates flow through from the tap.
  const handleDebugOpen = useCallback(
    (objectId: number, x: number, y: number) => {
      setOpen(false);
      openDebugContextMenu({ objectId, x, y, surface: "game" });
    },
    [setOpen, openDebugContextMenu],
  );

  const playCard = useCallback(
    (objectId: number) => {
      if (!hasPriority || !objects) return;
      const obj = objects[objectId];
      if (!obj) return;

      const allActions = collectObjectActions(legalActionsByObject, objectId as ObjectId);
      if (allActions.length === 0) return;

      inspectObject(null);
      setOpen(false);

      // #506: a lone card-consuming action (cycling / Channel — its cost
      // discards the card, CR 702.29a) must surface the choice modal so the
      // player explicitly opts in. resolveSingleActionDispatch is the single
      // decision authority.
      const auto = resolveSingleActionDispatch(allActions, obj);
      if (auto) {
        dispatchAction(auto);
      } else {
        setPendingAbilityChoice({ objectId: objectId as ObjectId, actions: allActions });
      }
    },
    [hasPriority, objects, legalActionsByObject, inspectObject, setPendingAbilityChoice, setOpen],
  );

  if (interactionDisabled || !player || !objects) return null;

  return (
    <FocusScope
      active={isOpen}
      containerRef={panelRef}
      initialFocusRef={closeRef}
      preventInitialScroll
      onEscape={() => setOpen(false)}
    >
      {({ onKeyDown }) => (
        <AnimatePresence>
          {isOpen && (
            <>
              <motion.div
                className="fixed inset-0 z-[90] bg-black/60"
                initial={{ opacity: 0 }}
                animate={{ opacity: 1 }}
                exit={{ opacity: 0 }}
                transition={{ duration: 0.2 }}
                onPointerDown={() => setOpen(false)}
              />

              {/* Covers the board until closed, so it is a modal dialog; that also
                  keeps Enter/Space on its controls instead of the game shortcuts. */}
              <motion.div
                ref={panelRef}
                role="dialog"
                aria-modal="true"
                aria-labelledby={titleId}
                tabIndex={-1}
                onKeyDown={onKeyDown}
                className="fixed inset-x-0 top-0 bottom-0 z-[91] flex flex-col border-t border-white/10 bg-[#0b1020]/96 backdrop-blur-md"
                style={{
                  paddingTop: "env(safe-area-inset-top)",
                  paddingBottom: "env(safe-area-inset-bottom)",
                }}
                initial={{ y: "100%" }}
                animate={{ y: 0 }}
                exit={{ y: "100%" }}
                transition={{ type: "spring", damping: 28, stiffness: 300 }}
                drag="y"
                dragConstraints={{ top: 0, bottom: 0 }}
                dragElastic={{ top: 0, bottom: 0.4 }}
                onDragEnd={(_, info) => {
                  if (info.offset.y > 120 || info.velocity.y > 600) {
                    setOpen(false);
                  }
                }}
              >
                <div className="flex shrink-0 flex-col gap-2 px-4 pt-3 pb-2">
                  <div className="flex items-center justify-between">
                    <span id={titleId} className="text-sm font-semibold text-white/80">
                      {t("hand.handTitle", { count: handCardIds.length })}
                    </span>
                    <button
                      ref={closeRef}
                      type="button"
                      onClick={() => setOpen(false)}
                      className="rounded-lg px-3 py-1 text-xs font-medium text-white/70 hover:bg-white/10 active:bg-white/20"
                    >
                      {t("common:actions.close")}
                    </button>
                  </div>
                  <CardOrganizerToolbar
                    sort={organizer.sort}
                    onSortChange={organizer.setSort}
                    filter={organizer.filter}
                    onFilterChange={organizer.setFilter}
                    showSort
                    showFilter
                    disabled={pendingObjectId != null}
                  />
                </div>

                <div
                  className="grid gap-3 overflow-y-auto overscroll-contain px-3 pb-4"
                  style={{ gridTemplateColumns: "repeat(auto-fill, minmax(170px, 1fr))" }}
                >
                  {organizer.ordered.map((id) => {
                    const obj = objects[id];
                    if (!obj) return null;
                    const isPlayable = hasPriority && playableObjectIds.has(Number(obj.id));
                    return (
                      <DrawerCard
                        key={obj.id}
                        objectId={obj.id}
                        cardName={obj.name}
                        oracleId={obj.printed_ref?.oracle_id}
                        faceName={obj.printed_ref?.face_name}
                        ownerPrinting={obj.printing}
                        isToken={obj.display_source === "Token"}
                        tokenImageRef={obj.token_image_ref}
                        manaCost={obj.mana_cost}
                        backFaceManaCost={obj.back_face?.mana_cost}
                        isPlayable={isPlayable}
                        hasPriority={hasPriority}
                        showPlayableGlow={priorityPauseLit}
                        stormCopyCount={prospectiveStormCounts[String(obj.id)]}
                        onPlay={playCard}
                        onDebugOpen={handleDebugOpen}
                      />
                    );
                  })}
                </div>
              </motion.div>
            </>
          )}
        </AnimatePresence>
      )}
    </FocusScope>
  );
}

interface DrawerCardProps {
  objectId: number;
  cardName: string;
  oracleId?: string;
  faceName?: string;
  ownerPrinting?: CardPrinting | null;
  isToken: boolean;
  tokenImageRef?: GameObject["token_image_ref"];
  manaCost: ManaCost;
  backFaceManaCost?: ManaCost;
  isPlayable: boolean;
  hasPriority: boolean;
  showPlayableGlow: boolean;
  stormCopyCount?: number;
  onPlay: (objectId: number) => void;
  onDebugOpen: (objectId: number, x: number, y: number) => void;
}

const DrawerCard = memo(function DrawerCard({
  objectId,
  cardName,
  oracleId,
  faceName,
  ownerPrinting,
  isToken,
  tokenImageRef,
  manaCost,
  backFaceManaCost,
  isPlayable,
  hasPriority,
  showPlayableGlow,
  stormCopyCount,
  onPlay,
  onDebugOpen,
}: DrawerCardProps) {
  const inspectObject = useUiStore((s) => s.inspectObject);
  const setPreviewSticky = useUiStore((s) => s.setPreviewSticky);
  const effectiveCost = useGameStore((s) => s.spellCosts[String(objectId)]);
  const { src, rungs, advanceFailedSource, ownerFace } = useCardImage(cardName, {
    size: "normal",
    oracleId,
    faceName,
    ownerPrinting,
    isToken,
    tokenImageRef,
  });
  const { displayCost, isReduced } = spellCostDisplay(effectiveCost, manaCost);
  const backFace = useBackFaceSpellCost(objectId, backFaceManaCost);

  // Mouse hover (desktop) + long-press (touch) both open the card preview, and
  // the hook tags the element with `data-card-hover` so usePreviewDismiss's
  // pointer poll keeps the preview alive while the cursor is over the card.
  // This is what lets a player read any card in the full-hand modal: the fanned
  // hand overlaps cards, so the modal is the only place to inspect the ones
  // hidden behind others — and that inspection must work for mouse and touch.
  const { handlers, firedRef } = useCardHover(objectId, "playerHand");

  const handleClick = useCallback(
    (e: React.MouseEvent) => {
      if (firedRef.current) {
        firedRef.current = false;
        return;
      }
      // Click-mode (sandbox debug interaction) routes the tap to the debug
      // context menu instead of the play/inspect path. The desktop fanned
      // hand handles this in `PlayerHand.handleCardClick`; mobile users only
      // see this drawer, so the same branch must live here too.
      if (useUiStore.getState().debugInteractionMode) {
        e.stopPropagation();
        onDebugOpen(objectId, e.clientX, e.clientY);
        return;
      }
      if (isPlayable) {
        onPlay(objectId);
      } else {
        inspectObject(objectId, undefined, "hover", "cursor", "playerHand");
        setPreviewSticky(true);
      }
    },
    [objectId, isPlayable, onPlay, onDebugOpen, inspectObject, setPreviewSticky, firedRef],
  );

  // The button clips its children, so the open chooser's ring replaces the
  // button's own glow instead of drawing an overlay that would be cut off.
  const choosing = useAbilityChoiceRing(objectId);
  const glowClass = choosing
    ? ABILITY_CHOICE_RING_CLASS
    : showPlayableGlow && hasPriority && isPlayable
      ? "ring-2 ring-cyan-400 shadow-[0_0_12px_3px_rgba(34,211,238,0.5)]"
      : "ring-1 ring-white/10";

  return (
    <button
      className={`relative aspect-[5/7] w-full overflow-hidden rounded-lg bg-gray-800 ${glowClass}`}
      data-object-id={objectId}
      onClick={handleClick}
      {...handlers}
    >
      {src ? (
        <CardFoilImage
          ownerFace={ownerFace}
          foilObjectId={objectId}
          src={src}
          {...getCardImageSrcSetProps(src, rungs)}
          alt={cardName}
          className="h-full w-full object-cover"
          draggable={false}
          onError={() => advanceFailedSource?.(src)}
        />
      ) : (
        <div className="h-full w-full bg-gray-700" />
      )}
      {/* @container overlay sized to the card so the pips scale in cqi with the
          drawer card's width instead of a fixed px size. */}
      <div className="pointer-events-none absolute inset-0 @container">
        <ManaCostPips cost={displayCost} isReduced={isReduced} backFace={backFace} size="fluid" />
      </div>
      {stormCopyCount !== undefined && (
        <StormCopyBadge count={stormCopyCount} variant="drawer" />
      )}
    </button>
  );
});
