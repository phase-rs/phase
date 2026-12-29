import { CardFoilImage } from "../animation/cardVfx/CardFoilOverlay.tsx";
import { ABILITY_CHOICE_RING_CLASS, useAbilityChoiceRing } from "../card/AbilityChoiceRing.tsx";
import {
  Fragment,
  memo,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactElement,
  type ReactNode,
  type RefObject,
} from "react";
import { AnimatePresence, motion, useIsPresent } from "framer-motion";
import { useTranslation } from "react-i18next";

import { CardBackFallback } from "../card/CardBackFallback.tsx";
import { ManaCostPips } from "../mana/ManaCostPips.tsx";
import { spellCostDisplay } from "../../viewmodel/costLabel.ts";
import { useBackFaceSpellCost } from "../../hooks/useBackFaceSpellCost.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useHandFlightVeil } from "../../hooks/useFlightVeil.ts";
import { useObjectBack } from "../../hooks/useObjectBack.ts";
import { isWatchedCardBack } from "../../viewmodel/cardProps.ts";
import { pendingCastForSeat } from "../../viewmodel/pendingCast.ts";
import { hoverOwner, useUiStore } from "../../stores/uiStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useCardImage } from "../../hooks/useCardImage.ts";
import { useClickPointerType } from "../../hooks/useClickPointerType.ts";
import { useCardHover } from "../../hooks/useCardHover.ts";
import { cancelDrawFlights } from "../../animation/director.ts";
import { GAME_Z } from "../../constants/ui.ts";
import { UNPLAYABLE_ROSE_EDGE } from "../../animation/unplayableCard.ts";
import { skipsDrawMotion } from "../../animation/cardFlightTiming.ts";
import { rememberReleaseFromElement } from "../../animation/releaseOrigin.ts";
import { useUnplayableNudge } from "../../hooks/useUnplayableNudge.ts";
import { getCardImageSrcSetProps } from "../card/cardImageSrcSet.ts";
import { useCanActForWaitingState, usePerspectivePlayerId } from "../../hooks/usePlayerId.ts";
import { useCanActivateCompanion, useHandArea, type HandAreaSection } from "../../hooks/useHandArea.ts";
import { useStateDisplay } from "../../hooks/useStateDisplay.ts";
import { dispatchAction } from "../../game/dispatch.ts";
import type { CardPrinting, CompanionInfo, GameObject, ManaCost, ObjectId, WaitingFor } from "../../adapter/types.ts";
import {
  collectObjectActions,
  isPlayOrCastAction,
  resolveSingleActionDispatch,
} from "../../viewmodel/cardActionChoice.ts";
import { ZONE_THEME, type ZoneTheme } from "../../viewmodel/zoneAffordance.ts";
import { useCardOrganizer } from "../modal/cardChoice/useCardOrganizer.ts";
import { CardOrganizerToolbar } from "../modal/cardChoice/CardOrganizerToolbar.tsx";
import { FocusScope } from "../ui/FocusScope.tsx";
import { StormCopyBadge } from "./StormCopyBadge.tsx";
import { useAimDrag, type AimPoint } from "../../hooks/useAimDrag.ts";
import { AimDragArrow } from "../targeting/AimDragArrow.tsx";
import { computeReorderedHand } from "./handInsertionSlot.ts";
import {
  DRAWER_CARD_BOX_CLASS,
  DRAWER_REORDER_BUTTON_BOX_CLASS,
  DRAWER_REORDER_STRIP_CLASS,
  drawerOrderIsEditable,
  handOrganization,
} from "./handFanPresentation.ts";

// Stable empty lookup so an undefined `objects` (pre-game) never busts the
// organizer's filter memo with a fresh `{}` each render.
const EMPTY_OBJECTS: Record<string, GameObject> = {};
const EMPTY_STORM_COUNTS: Record<string, number> = {};

// These prompts are answered on the board the drawer covers.
const BOARD_ANSWERED_PROMPTS: Partial<Record<WaitingFor["type"], true>> = {
  TargetSelection: true,
  TriggerTargetSelection: true,
  EquipTarget: true,
  DeclareAttackers: true,
  DeclareBlockers: true,
  ChooseXValue: true,
  PayAmountChoice: true,
};

interface MobileHandDrawerProps {
  interactionDisabled?: boolean;
}

/** The drawer's backdrop and panel. Once the drawer starts closing they take no pointer,
 *  focus or accessibility tree entry, so a control behind the exiting drawer can be tapped
 *  at once instead of being swallowed by the leftover backdrop. */
function MobileHandDrawerSurface({
  panelRef,
  titleId,
  onKeyDown,
  onBackdropDismiss,
  children,
}: {
  panelRef: RefObject<HTMLDivElement | null>;
  titleId: string;
  onKeyDown: (event: ReactKeyboardEvent<HTMLDivElement>) => void;
  onBackdropDismiss: () => void;
  children: ReactNode;
}) {
  const isPresent = useIsPresent();
  return (
    <>
      <motion.div
        className={`fixed inset-0 bg-black/60 ${isPresent ? "" : "pointer-events-none"}`}
        style={{ zIndex: GAME_Z.mobileHandBackdrop }}
        initial={{ opacity: 0 }}
        animate={{ opacity: 1 }}
        exit={{ opacity: 0 }}
        transition={{ duration: 0.2 }}
        aria-hidden="true"
        inert={!isPresent}
        onPointerDown={() => {
          if (isPresent) onBackdropDismiss();
        }}
      />

      {/* Covers the board until closed, so it is a modal dialog; that also
          keeps Enter/Space on its controls instead of the game shortcuts. */}
      <motion.div
        ref={panelRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-hidden={isPresent ? undefined : true}
        inert={!isPresent}
        data-hand-drawer-state={isPresent ? "open" : "closing"}
        tabIndex={-1}
        onKeyDown={onKeyDown}
        className={`fixed inset-x-0 top-0 bottom-0 flex flex-col border-t border-white/10 bg-[#0b1020]/96 backdrop-blur-md ${isPresent ? "" : "pointer-events-none"}`}
        style={{
          zIndex: GAME_Z.mobileHandDrawer,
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
          if (isPresent && (info.offset.y > 120 || info.velocity.y > 600)) {
            onBackdropDismiss();
          }
        }}
      >
        {children}
      </motion.div>
    </>
  );
}

export function MobileHandDrawer({ interactionDisabled = false }: MobileHandDrawerProps) {
  const { t } = useTranslation(["game", "common"]);
  const titleId = useId();
  const panelRef = useRef<HTMLDivElement>(null);
  const closeRef = useRef<HTMLButtonElement>(null);
  const isOpen = useUiStore((s) => s.mobileHandOpen);
  // A draw in flight aims at the surface that was showing. Settle it when that
  // surface changes, so its card is not missing from the drawer or the fan,
  // and drop its wait from the active step.
  const drawSurfaceOpen = useRef(isOpen);
  useLayoutEffect(() => {
    if (drawSurfaceOpen.current === isOpen) return;
    drawSurfaceOpen.current = isOpen;
    cancelDrawFlights();
  }, [isOpen]);
  const setOpen = useUiStore((s) => s.setMobileHandOpen);
  const playerId = usePerspectivePlayerId();
  const player = useGameStore((s) => s.gameState?.players[playerId]);
  const objects = useGameStore((s) => s.gameState?.objects);
  const gameMode = useGameStore((s) => s.gameMode);
  const prospectiveStormCounts = useGameStore(
    (s) => s.gameState?.derived?.prospective_storm_counts ?? EMPTY_STORM_COUNTS,
  );
  const legalActionsByObject = useGameStore((s) => s.legalActionsByObject);
  const leaveInspect = useUiStore((s) => s.leaveInspect);
  const setPendingAbilityChoice = useUiStore((s) => s.setPendingAbilityChoice);
  const openDebugContextMenu = useUiStore((s) => s.openDebugContextMenu);

  const canActForWaitingState = useCanActForWaitingState();
  const { priorityPauseLit } = useStateDisplay();
  const hasPriority = useGameStore((s) =>
    canActForWaitingState && s.waitingFor?.type === "Priority",
  );
  const waitingForType = useGameStore((s) => s.waitingFor?.type);
  const pendingObjectId = useGameStore((s) => pendingCastForSeat(s.gameState, playerId));

  useEffect(() => {
    if (!interactionDisabled) return;
    setOpen(false);
    if (useUiStore.getState().previewSource === "playerHand") {
      useUiStore.getState().dismissPreview();
    }
  }, [interactionDisabled, setOpen]);

  useEffect(() => {
    if (useGameStore.getState().gameMode === "spectate") return;
    if (
      canActForWaitingState
      && waitingForType !== undefined
      && BOARD_ANSWERED_PROMPTS[waitingForType]
    ) {
      setOpen(false);
    }
  }, [canActForWaitingState, waitingForType, setOpen]);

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

  // The displayed indices only map to the engine hand while unsorted and unfiltered.
  const ownSort = usePreferencesStore((s) => s.handSort);
  const setHandSort = usePreferencesStore((s) => s.setHandSort);
  const ownFilter = useUiStore((s) => s.handFilter);
  const { sort: handSort, filter: handFilter } = handOrganization(ownSort, ownFilter, gameMode);
  const setHandFilter = useUiStore((s) => s.setHandFilter);
  const {
    hand: handCardIds, exile: exileCards, graveyard: graveyardCards, companion: companionCards,
  } = useHandArea(playerId);
  const canActivateCompanion = useCanActivateCompanion();
  const organizer = useCardOrganizer({
    cards: handCardIds,
    objects: objects ?? EMPTY_OBJECTS,
    playableIds: playableObjectIds,
    sort: { value: handSort, onChange: setHandSort },
    filter: { value: handFilter, onChange: setHandFilter },
  });
  const reorderHand = player?.hand;
  // A card left out of the drawer shifts every slot after it, so it locks reorder too.
  const reorderEnabled = pendingObjectId === null && handCardIds.length === (reorderHand?.length ?? 0)
    && drawerOrderIsEditable(handSort, handFilter, handCardIds.length, gameMode);
  const moveCard = useCallback((objectId: ObjectId, targetSlot: number) => {
    const ui = useUiStore.getState();
    if (!ui.mobileHandOpen || interactionDisabled || ui.boardChoiceLayerActive || !reorderEnabled || !reorderHand) return;
    const game = useGameStore.getState();
    const liveHand = game.gameState?.players[playerId]?.hand;
    // A slot is relative to the rendered order, not just its membership.
    if (game.pendingUndoId !== null || pendingCastForSeat(game.gameState, playerId) !== null
      || !liveHand || liveHand.length !== reorderHand.length || liveHand.some((id, index) => id !== reorderHand[index])) return;
    const order = computeReorderedHand(reorderHand, objectId, targetSlot, false);
    if (order) return dispatchAction({ type: "ReorderHand", data: { order } }, playerId);
  }, [interactionDisabled, playerId, reorderEnabled, reorderHand]);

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
    async (objectId: number, surface: HTMLButtonElement | null) => {
      if (!hasPriority || !objects) return;
      const obj = objects[objectId];
      if (!obj) return;

      const allActions = collectObjectActions(legalActionsByObject, objectId as ObjectId);
      if (allActions.length === 0) return;

      // #506: a lone card-consuming action (cycling / Channel — its cost
      // discards the card, CR 702.29a) must surface the choice modal so the
      // player explicitly opts in. resolveSingleActionDispatch is the single
      // decision authority.
      const auto = resolveSingleActionDispatch(allActions, obj);
      // The drawer can finish closing before the engine returns its event.
      const forgetRelease = auto && isPlayOrCastAction(auto) && !skipsDrawMotion()
        && usePreferencesStore.getState().animationSpeedMultiplier > 0
        ? rememberReleaseFromElement(objectId, surface) : undefined;
      leaveInspect(objectId);
      setOpen(false);
      if (auto) {
        try {
          await dispatchAction(auto);
        } finally {
          forgetRelease?.();
        }
      } else {
        setPendingAbilityChoice({ objectId: objectId as ObjectId, actions: allActions });
      }
    },
    [hasPriority, objects, legalActionsByObject, leaveInspect, setPendingAbilityChoice, setOpen],
  );

  const activateCompanion = () => {
    setOpen(false);
    void dispatchAction({ type: "CompanionToHand" });
  };

  if (interactionDisabled || !player || !objects) return null;

  const drawerCard = (obj: GameObject, theme?: ZoneTheme) => (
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
      isPlayable={hasPriority && playableObjectIds.has(Number(obj.id))}
      hasPriority={hasPriority}
      showPlayableGlow={priorityPauseLit}
      stormCopyCount={prospectiveStormCounts[String(obj.id)]}
      theme={theme}
      onPlay={playCard}
      onDebugOpen={handleDebugOpen}
    />
  );
  // The rest of the hand area is listed too: a crowded fan leaves those cards only a
  // thin strip, and this drawer is where every one has a full-size target.
  const sections: Record<Exclude<HandAreaSection, "hand">, { label: string; cards: ReactElement[] }> = {
    exile: { label: t("zone.exile"), cards: exileCards.map((obj) => drawerCard(obj, ZONE_THEME.exile)) },
    graveyard: { label: t("zone.graveyard"), cards: graveyardCards.map((obj) => drawerCard(obj, ZONE_THEME.graveyard)) },
    companion: {
      label: t("zone.companion"),
      cards: companionCards.map((companion) => (
        <CompanionDrawerCard
          key="companion"
          companion={companion}
          canActivate={canActivateCompanion}
          onActivate={activateCompanion}
        />
      )),
    },
  };
  const shownSections = Object.entries(sections).filter(([, { cards }]) => cards.length > 0);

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
            <MobileHandDrawerSurface
              panelRef={panelRef}
              titleId={titleId}
              onKeyDown={onKeyDown}
              onBackdropDismiss={() => setOpen(false)}
            >
                <div className="flex shrink-0 flex-col gap-2 px-4 pt-3 pb-2">
                  <div className="flex items-center justify-between">
                    <span id={titleId} className="text-sm font-semibold text-white/80">
                      {[
                        t("hand.handTitle", { count: handCardIds.length }),
                        // These sit below the hand, so the title says they are there.
                        ...shownSections.map(([, { label, cards }]) => `${label} (${cards.length})`),
                      ].join(" · ")}
                    </span>
                    <button
                      ref={closeRef}
                      type="button"
                      onClick={() => setOpen(false)}
                      className="rounded-lg px-3 py-1 text-xs font-medium text-white/70 hover:bg-white/10 active:bg-white/20 pointer-coarse:min-h-11 pointer-coarse:min-w-11"
                    >
                      {t("common:actions.close")}
                    </button>
                  </div>
                  {gameMode !== "spectate" && (
                    <CardOrganizerToolbar
                      className="flex flex-wrap items-center gap-2 text-xs text-slate-300 pointer-coarse:[&_select]:min-h-11 pointer-coarse:[&_select]:min-w-11"
                      sort={organizer.sort}
                      onSortChange={organizer.setSort}
                      filter={organizer.filter}
                      onFilterChange={organizer.setFilter}
                      showSort
                      showFilter
                      disabled={pendingObjectId != null}
                    />
                  )}
                </div>

                <div
                  data-aim-scroll
                  data-draw-drawer-hand={playerId}
                  className="relative grid gap-3 overflow-y-auto overscroll-contain px-3 pb-4"
                  style={{ gridTemplateColumns: "repeat(auto-fill, minmax(170px, 1fr))" }}
                >
                  {organizer.ordered.map((id) => {
                    const obj = objects[id];
                    if (!obj) return null;
                    return (
                      <div key={obj.id} data-drawer-slot={obj.id} className="min-w-0">
                        {isWatchedCardBack(obj, gameMode) ? <DrawerCardBack objectId={obj.id} /> : drawerCard(obj)}
                        {reorderEnabled && (
                          <DrawerReorderControls
                            objectId={obj.id}
                            name={obj.name}
                            hand={player.hand}
                            enabled={isOpen}
                            moveCard={moveCard}
                          />
                        )}
                      </div>
                    );
                  })}
                  {shownSections.map(([section, { label, cards }]) => (
                    <Fragment key={section}>
                      <h3 className="col-span-full text-sm font-semibold text-white/80">{label}</h3>
                      {cards.map((card) => (
                        <div key={card.key} data-drawer-wing={section} className="min-w-0">
                          {card}
                        </div>
                      ))}
                    </Fragment>
                  ))}
                </div>
            </MobileHandDrawerSurface>
          )}
        </AnimatePresence>
      )}
    </FocusScope>
  );
}

const REORDER_BUTTON_CLASS = `${DRAWER_REORDER_BUTTON_BOX_CLASS} rounded bg-slate-800 px-2 text-white disabled:opacity-30`;

function DrawerReorderControls({ objectId, name, hand, enabled, moveCard }: {
  objectId: ObjectId;
  name: string;
  hand: readonly ObjectId[];
  enabled: boolean;
  moveCard: (objectId: ObjectId, slot: number) => void | Promise<void>;
}) {
  const { t } = useTranslation("game");
  const index = hand.indexOf(objectId);
  const slotAt = (point: AimPoint) => {
    const value = document.elementFromPoint(point.x, point.y)?.closest("[data-drawer-slot]")?.getAttribute("data-drawer-slot");
    return value == null ? -1 : hand.indexOf(Number(value));
  };
  const aim = useAimDrag({
    enabled,
    identity: hand,
    accepts: (point) => {
      const slot = slotAt(point);
      return slot >= 0 && slot !== index;
    },
    drop: (point) => {
      const slot = slotAt(point);
      if (slot >= 0) return moveCard(objectId, slot);
    },
  });
  const handleLabel = t("hand.reorderCard", { card: name });
  return (
    <div className={DRAWER_REORDER_STRIP_CLASS}>
      <button type="button" className={REORDER_BUTTON_CLASS}
        aria-label={t("cardChoice.moveCardEarlier", { card: name })}
        disabled={!enabled || index <= 0}
        onClick={() => moveCard(objectId, index - 1)}>←</button>
      <button type="button" className={`${REORDER_BUTTON_CLASS} touch-none`}
        aria-label={handleLabel} title={handleLabel} disabled={!enabled}
        onPointerDownCapture={aim.onPointerDown}>⠿</button>
      <button type="button" className={REORDER_BUTTON_CLASS}
        aria-label={t("cardChoice.moveCardLater", { card: name })}
        disabled={!enabled || index < 0 || index === hand.length - 1}
        onClick={() => moveCard(objectId, index + 1)}>→</button>
      <AimDragArrow line={aim.line} />
    </div>
  );
}

/** The zone's border and translucent wash, drawn over the card's face as in the fan. */
function DrawerZoneWash({ theme }: { theme: ZoneTheme }) {
  return <div className={`pointer-events-none absolute inset-0 rounded-lg border ${theme.cardBorder} ${theme.overlayCard}`} />;
}

/** The companion as the fan offers it (see CompanionFanCard): a name and a printing with no
 *  `ObjectId`, so it has no cost, preview or draw flight, and carries no card attributes. */
function CompanionDrawerCard({ companion, canActivate, onActivate }: {
  companion: CompanionInfo;
  canActivate: boolean;
  onActivate: () => void;
}) {
  const { t } = useTranslation("game");
  const cardName = companion.card.card.name;
  const { src, rungs, advanceFailedSource, ownerFace } = useCardImage(cardName, {
    size: "normal",
    // The hook admits an owner printing only with the face's Oracle id.
    oracleId: companion.card.card.scryfall_oracle_id ?? undefined,
    ownerPrinting: companion.printing,
  });
  const { rose: refusalRose, nudge, roseShadow } = useUnplayableNudge();
  const cardRef = useRef<HTMLButtonElement>(null);
  const edgeClass = canActivate ? ZONE_THEME.companion.ring : refusalRose ? UNPLAYABLE_ROSE_EDGE : "";
  return (
    <motion.button
      ref={cardRef}
      type="button"
      aria-label={t(canActivate ? "zone.companionActivate" : "zone.companionTitle", { name: cardName })}
      className={`relative ${DRAWER_CARD_BOX_CLASS} overflow-hidden rounded-lg bg-gray-800 ${edgeClass}`}
      style={{ boxShadow: canActivate ? "" : roseShadow }}
      onClick={() => {
        if (canActivate) onActivate();
        else nudge(cardRef.current);
      }}
    >
      {src ? (
        <CardFoilImage
          ownerFace={ownerFace}
          src={src}
          {...getCardImageSrcSetProps(src, rungs)}
          alt={cardName}
          className="h-full w-full object-cover"
          draggable={false}
          onError={() => advanceFailedSource?.(src)}
        />
      ) : (
        <div className="flex h-full w-full items-center justify-center bg-gray-700 p-2 text-center text-xs text-white/80">
          {cardName}
        </div>
      )}
      <DrawerZoneWash theme={ZONE_THEME.companion} />
    </motion.button>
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
  /** Set for a card castable from another zone. */
  theme?: ZoneTheme;
  onPlay: (objectId: number, surface: HTMLButtonElement | null) => Promise<void>;
  onDebugOpen: (objectId: number, x: number, y: number) => void;
}

/** A watched player's hidden card: the same back as in the other hands, and nothing to press. */
function DrawerCardBack({ objectId }: { objectId: ObjectId }) {
  const veil = useHandFlightVeil(objectId);
  return (
    <div
      className={DRAWER_CARD_BOX_CLASS}
      style={{ visibility: veil.invisible ? "hidden" : undefined, opacity: veil.interrupt ? 0 : 1 }}
      data-object-id={objectId}
      data-draw-hand-card={objectId}
      data-drawer-card={objectId}
    >
      <CardBackFallback sleeve={useObjectBack(objectId)} className="h-full w-full rounded-lg border border-gray-600 shadow-md" />
    </div>
  );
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
  theme,
  onPlay,
  onDebugOpen,
}: DrawerCardProps) {
  const inspectObjectSticky = useUiStore((s) => s.inspectObjectSticky);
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
  const { rose: refusalRose, nudge, roseShadow } = useUnplayableNudge();
  const cardRef = useRef<HTMLButtonElement>(null);

  const veil = useHandFlightVeil(objectId);
  const { handlers: clickHandlers, takePointerType } = useClickPointerType(undefined, veil.interrupt);
  const handleClick = useCallback(
    (e: React.MouseEvent) => {
      const pointerType = takePointerType(e);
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
        void onPlay(objectId, cardRef.current);
      } else {
        nudge(cardRef.current);
        inspectObjectSticky(objectId, undefined, "cursor", undefined, "playerHand", hoverOwner(objectId), pointerType);
      }
    },
    [objectId, isPlayable, onPlay, onDebugOpen, inspectObjectSticky, firedRef, nudge, takePointerType],
  );

  // The button clips its children, so the open chooser's ring replaces the
  // button's own glow instead of drawing an overlay that would be cut off.
  const choosing = useAbilityChoiceRing(objectId);
  const refused = !isPlayable && refusalRose;
  const glowClass = choosing
    ? ABILITY_CHOICE_RING_CLASS
    // The zone ring and the refusal edge are both shadows, so only one is set.
    : theme && !refused
      ? theme.ring
      : showPlayableGlow && hasPriority && isPlayable
        ? "ring-2 ring-cyan-400 shadow-[0_0_12px_3px_rgba(34,211,238,0.5)]"
        : "ring-1 ring-white/10";

  return (
    <motion.button
      ref={cardRef}
      className={`relative ${DRAWER_CARD_BOX_CLASS} overflow-hidden rounded-lg bg-gray-800 ${glowClass} ${refused ? UNPLAYABLE_ROSE_EDGE : ""}`}
      style={{
        boxShadow: !isPlayable ? roseShadow : "",
        visibility: veil.invisible ? "hidden" : undefined,
        opacity: veil.interrupt ? 0 : 1,
      }}
      data-object-id={objectId}
      data-draw-hand-card={objectId}
      {...clickHandlers}
      data-drawer-card={objectId}
      onClick={handleClick}
      {...handlers}
    >
      {src ? (
        <CardFoilImage
          ownerFace={ownerFace}
          foilHidden={veil.hidden}
          foilObjectId={objectId}
          src={src}
          {...getCardImageSrcSetProps(src, rungs)}
          alt={cardName}
          className="h-full w-full object-cover"
          draggable={false}
          onError={() => advanceFailedSource?.(src)}
        />
      ) : (
        <div className="flex h-full w-full items-center justify-center bg-gray-700 p-2 text-center text-xs text-white/80">
          {cardName}
        </div>
      )}
      {theme && <DrawerZoneWash theme={theme} />}
      {/* @container overlay sized to the card so the pips scale in cqi with the
          drawer card's width instead of a fixed px size. */}
      <div className="pointer-events-none absolute inset-0 @container">
        <ManaCostPips cost={displayCost} isReduced={isReduced} backFace={backFace} size="fluid" />
      </div>
      {stormCopyCount !== undefined && (
        <StormCopyBadge count={stormCopyCount} variant="drawer" />
      )}
    </motion.button>
  );
});
