import type { ParseKeys } from "i18next";
import { AbilityChoiceRing } from "../card/AbilityChoiceRing.tsx";
import { useCallback, useMemo, useRef, useState, type ReactNode, type RefObject } from "react";
import { useTranslation } from "react-i18next";

import type { GameAction, GameObject, ObjectId } from "../../adapter/types.ts";
import { CardImage } from "../card/CardImage.tsx";
import { objectImageProps } from "../../services/cardImageLookup.ts";
import { FocusScope } from "../ui/FocusScope.tsx";
import { ModalPanelShell } from "../ui/ModalPanelShell.tsx";
import { ScrollableCardStrip } from "../modal/ChoiceOverlay.tsx";
import { CardOrganizerToolbar } from "../modal/cardChoice/CardOrganizerToolbar.tsx";
import { useCardOrganizer } from "../modal/cardChoice/useCardOrganizer.ts";
import { PopoverMenu } from "../menu/PopoverMenu.tsx";
import { useInspectHoverProps } from "../../hooks/useInspectHoverProps.ts";
import { timeCounterOf, useCounterDisplay } from "../../hooks/useCounterDisplay.ts";
import { useObjectBack } from "../../hooks/useObjectBack.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { useCanActForWaitingState, usePlayerId } from "../../hooks/usePlayerId.ts";
import { useGameDispatch } from "../../hooks/useGameDispatch.ts";
import {
  getPlayerZoneIds,
  getWaitingForObjectChoiceIds,
  isFaceDownExileCardVisibleToViewer,
  isLibraryCardRevealedToViewer,
} from "../../viewmodel/gameStateView.ts";
import { CASTABLE_AFFORDANCE_ACTIVE } from "../../viewmodel/castableAffordance.ts";
import {
  collectObjectActions,
  isManaObjectAction,
  isPlayOrCastAction,
  resolveSingleActionDispatch,
} from "../../viewmodel/cardActionChoice.ts";
import { DebugCardContextMenu } from "../chrome/DebugCardContextMenu.tsx";
import { debugContextMenuPoint } from "../chrome/debugContextMenuPosition.ts";
import { CounterTooltip } from "../ui/CounterTooltip.tsx";

// Stable empty lookup so an absent `objects` never busts the organizer's memo.
const EMPTY_OBJECTS: Record<ObjectId, GameObject | undefined> = {};

interface ZoneViewerProps {
  zone: "graveyard" | "exile" | "library";
  playerId: number;
  onClose: () => void;
  onPrepareActionClose?: () => void;
  returnFocusRef?: RefObject<HTMLElement | SVGElement | null>;
}

const ZONE_TITLE_KEYS = {
  graveyard: "zone.graveyard",
  exile: "zone.exile",
  library: "zone.library",
} as const satisfies Record<ZoneViewerProps["zone"], ParseKeys<"game">>;

const ZONE_TITLE_LOWER_KEYS = {
  graveyard: "zone.graveyardLower",
  exile: "zone.exileLower",
  library: "zone.libraryLower",
} as const satisfies Record<ZoneViewerProps["zone"], ParseKeys<"game">>;

/** The open organizer's controls: a focus scope inside the viewer's, so Tab stays
 *  on them and focus goes back to the viewer if they leave while focused. */
function OrganizerControls({ onEscape, children }: { onEscape: () => void; children: ReactNode }) {
  const containerRef = useRef<HTMLDivElement>(null);
  return (
    <FocusScope active containerRef={containerRef} onEscape={onEscape}>
      {({ onKeyDown }) => (
        <div
          ref={containerRef}
          tabIndex={-1}
          onKeyDown={onKeyDown}
          className="px-3 py-2 focus:outline-none"
        >
          {children}
        </div>
      )}
    </FocusScope>
  );
}

/** Keyed by pile, so a viewer moved to another pile for a choice starts over
 *  rather than hiding that pile's cards with the filter set on the last one. */
export function ZoneViewer(props: ZoneViewerProps) {
  return <ZoneViewerPanel key={`${props.zone}:${props.playerId}`} {...props} />;
}

function ZoneViewerPanel({
  zone,
  playerId,
  onClose,
  onPrepareActionClose,
  returnFocusRef,
}: ZoneViewerProps) {
  const { t } = useTranslation("game");
  const objects = useGameStore((s) => s.gameState?.objects);
  const gameState = useGameStore((s) => s.gameState);
  const waitingFor = useGameStore((s) => s.waitingFor);
  const dispatch = useGameStore((s) => s.dispatch);
  const legalActionsByObject = useGameStore((s) => s.legalActionsByObject);
  const dismissPreview = useUiStore((s) => s.dismissPreview);
  const setPendingAbilityChoice = useUiStore((s) => s.setPendingAbilityChoice);
  const openDebugContextMenu = useUiStore((s) => s.openDebugContextMenu);
  const debugInteractionMode = useUiStore((s) => s.debugInteractionMode);
  const debugMenuAnchorRef = useRef<HTMLElement | null>(null);
  const dispatchAction = useGameDispatch();
  const canActForWaitingState = useCanActForWaitingState();
  const viewerId = usePlayerId();
  const zoneIds = useMemo(
    () => getPlayerZoneIds(gameState, zone, playerId),
    [gameState, playerId, zone],
  );

  const cards = useMemo(() => {
    if (!objects) return [];
    const resolved = zoneIds.map((id) => objects[id]).filter(Boolean) as GameObject[];
    // The library viewer shows only the cards whose identities Rust projected
    // for this viewer, top-first. Unrevealed cards are omitted entirely.
    if (zone === "library") {
      return resolved.filter((obj) => isLibraryCardRevealedToViewer(gameState, obj.id, viewerId));
    }
    return resolved;
  }, [objects, zoneIds, zone, gameState, viewerId, playerId]);

  const hasPriority = waitingFor?.type === "Priority" && canActForWaitingState;

  // Display-only organizing of a graveyard, sharing the hand's mechanism: it
  // only permutes/hides what is shown. Graveyards alone are organized: exile can
  // hold cards face down for this viewer, whose place in a sort or presence in a
  // filter would tell what they are, and a library is shown in library order.
  const canOrganize = zone === "graveyard";
  const graveyardSort = usePreferencesStore((s) => s.graveyardSort);
  const setGraveyardSort = usePreferencesStore((s) => s.setGraveyardSort);
  const cardIds = useMemo(() => cards.map((obj) => obj.id), [cards]);
  // Every card the engine offers an action for, as the hand's "Playable" does.
  const playableIds = useMemo(
    () => new Set(
      cardIds.filter((id) => collectObjectActions(legalActionsByObject, id).length > 0),
    ),
    [cardIds, legalActionsByObject],
  );
  const organizer = useCardOrganizer({
    cards: cardIds,
    objects: objects ?? EMPTY_OBJECTS,
    playableIds,
    sort: { value: graveyardSort, onChange: setGraveyardSort },
  });
  // Each prompt, and each step of one, starts unfiltered: its cards can differ
  // from the last step's under the same prompt type (Grim Discovery's creature
  // target, then its land target), so a filter left on could hide all of them.
  const prompt = canActForWaitingState && !hasPriority ? waitingFor : null;
  const [lastPrompt, setLastPrompt] = useState(prompt);
  if (prompt !== lastPrompt) {
    setLastPrompt(prompt);
    if (prompt) organizer.setFilter("none");
  }
  const shownCards = useMemo(
    () => canOrganize
      ? organizer.ordered.map((id) => objects?.[id]).filter((obj) => obj !== undefined)
      : cards,
    [canOrganize, cards, objects, organizer.ordered],
  );

  const canDelveFromGraveyard =
    zone === "graveyard"
    && canActForWaitingState
    && waitingFor?.type === "ManaPayment"
    && waitingFor.data.convoke_mode === "Delve";

  const currentLegalTargets = useMemo(() => {
    const targets = new Set<number>();
    if (!canActForWaitingState) return targets;
    for (const objectId of getWaitingForObjectChoiceIds(waitingFor)) {
      targets.add(objectId);
    }
    return targets;
  }, [canActForWaitingState, waitingFor]);

  // Click-to-cast mirrors ZoneHand: a lone non-confirming action dispatches
  // immediately, otherwise the shared ability-choice modal opens. Closing the
  // viewer surfaces that modal (DialogHost z-40) which would otherwise sit
  // behind the ZoneViewer panel (z-50), and matches Arena dismissing the zone
  // view once a cast begins. resolveSingleActionDispatch is the single
  // auto-vs-confirm authority — never re-decided inline here.
  const handleCast = useCallback(
    (target: GameObject, actions: GameAction[]) => {
      // Casting/play dispatch is asynchronous. Hand focus restoration to a
      // durable launcher before dispatch starts, because the viewer unmounts
      // immediately and the focused pile may disappear only when the engine's
      // later snapshot removes its final card.
      onPrepareActionClose?.();
      // The viewer unmounts with the cast, so no leave will follow: close at once,
      // even while a refusal holds hover previews back.
      dismissPreview();
      const auto = resolveSingleActionDispatch(actions, target);
      if (auto) {
        dispatch(auto);
      } else {
        setPendingAbilityChoice({ objectId: target.id, actions });
      }
      onClose();
    },
    [dispatch, dismissPreview, onClose, onPrepareActionClose, setPendingAbilityChoice],
  );

  const zoneLabel = t(ZONE_TITLE_KEYS[zone]);

  return (
    <ModalPanelShell
      title={
        canOrganize && organizer.filter !== "none"
          ? t("zone.zoneTitleFiltered", {
              zone: zoneLabel,
              shown: shownCards.length,
              count: cards.length,
            })
          : t("zone.zoneTitle", { zone: zoneLabel, count: cards.length })
      }
      onClose={onClose}
      returnFocusRef={returnFocusRef}
      // Gated on the true card count, so a filter that hides every card can
      // still be cleared.
      headerActions={canOrganize && cards.length > 0 && (
        <PopoverMenu
          ariaLabel={t("zone.organizeGraveyard")}
          // A dialog takes focus as it opens: the panel's focus scope owns Tab,
          // so the controls could not be tabbed into from the trigger.
          variant="dialog"
          ownsActivationKeys
          menuWidthPx={220}
          triggerClassName="flex h-10 w-10 shrink-0 items-center justify-center rounded-[8px] border border-white/10 bg-slate-950/80 text-slate-400 transition hover:bg-slate-900 hover:text-white lg:h-11 lg:w-11"
        >
          {(close) => (
            <OrganizerControls onEscape={close}>
              <CardOrganizerToolbar
                className="flex flex-col gap-2 text-xs text-slate-300 pointer-coarse:[&_select]:min-h-11 pointer-coarse:[&_select]:min-w-11"
                sort={organizer.sort}
                onSortChange={organizer.setSort}
                filter={organizer.filter}
                onFilterChange={organizer.setFilter}
                showSort
                showFilter
              />
            </OrganizerControls>
          )}
        </PopoverMenu>
      )}
      maxWidthClassName="max-w-5xl"
      bodyClassName="flex min-h-0 flex-col"
      overlayClassName="z-[60]"
    >
      {/* A flex column, so below lg the card strip grows into the panel body
          and sizes its cards from the height it gets (see ScrollableCardStrip). */}
      <div className="flex min-h-0 flex-1 flex-col px-2 pb-2 lg:px-6 lg:pb-6">
        {cards.length === 0 ? (
          <p className="py-8 text-center text-sm italic text-gray-600">
            {t("zone.noCardsIn", { zone: t(ZONE_TITLE_LOWER_KEYS[zone]) })}
          </p>
        ) : shownCards.length === 0 ? (
          <p className="py-8 text-center text-sm italic text-gray-600">
            {t("zone.noFilterMatches")}
          </p>
        ) : (
          <ScrollableCardStrip stripClassName="zone-viewer-strip">
            {shownCards.map((obj) => {
              // CR 702.81a + CR 702.143a + CR 715.3a + CR 702.62a + CR 702.170d + CR 702.185a:
              // Engine surfaces a CastSpell-family action for every legally
              // castable graveyard/exile card (Retrace, Adventure, Foretell,
              // Suspend, Plot, Warp, etc.), and an ActivateAbility for abilities
              // that function from the zone (Unearth, Scavenge, Encore). The zone
              // viewer surfaces whatever the engine reports — no per-mechanic
              // permission inspection.
              //
              // CR 401.5 + CR 118.9 + CR 702.170f: for `library`, the engine only
              // surfaces an action on the top card when a TopOfLibraryCastPermission
              // (Future Sight, Bolas's Citadel, Mystic Forge, …) or a plot-from-top
              // permission (Fblthp, Lost on the Range) is active, so the playable
              // affordance naturally lands on the revealed top.
              //
              // CR 715.3d / CR 400.7i: this includes opponent-OWNED cards in
              // exile the viewer was granted permission to play (Hostage Taker,
              // Gonti, Thief of Sanity). Those live in the owner's exile pile,
              // so castability must NOT be gated on the pile belonging to the
              // viewer — `legalActionsByObject` (engine authority, keyed to the
              // player the permission was granted to) is the sole gate.
              const castActions = hasPriority
                ? collectObjectActions(legalActionsByObject, obj.id)
                : [];
              const delveActions = canDelveFromGraveyard
                ? collectObjectActions(legalActionsByObject, obj.id).filter((action) =>
                    isManaObjectAction(action, obj),
                  )
                : [];
              const isValidTarget = currentLegalTargets.has(obj.id);
              // CR 406.3 + CR 702.75a + CR 702.143e: a face-down card sitting
              // in the shared exile pile (Hideaway, Foretell) carries its real
              // name/printed_ref in the raw single-player state regardless of
              // viewer — `isFaceDownExileCardVisibleToViewer` is the client
              // half of the engine's look-permission gate, so an opponent's
              // hidden exile renders as a face-down placeholder instead of
              // leaking its identity.
              const isHiddenFromViewer =
                zone === "exile" && obj.face_down && !isFaceDownExileCardVisibleToViewer(gameState, obj, viewerId);
              return (
                <ZoneCard
                  key={obj.id}
                  obj={obj}
                  isValidTarget={isValidTarget}
                  canCast={castActions.length > 0}
                  castTitle={t(
                    castActions.every(isPlayOrCastAction)
                      ? "zone.castFromZone"
                      : "zone.activateFromZone",
                    {
                      zone: zoneLabel,
                      name: isHiddenFromViewer ? t("card.faceDownName") : obj.name,
                    },
                  )}
                  hiddenFromViewer={isHiddenFromViewer}
                  showTimeCounter={zone === "exile" && !isHiddenFromViewer}
                  debugInteractionMode={debugInteractionMode}
                  onOpenDebugMenu={(launcher, x, y) => {
                    debugMenuAnchorRef.current = launcher;
                    const point = debugContextMenuPoint(launcher, x, y);
                    openDebugContextMenu({
                      objectId: obj.id,
                      ...point,
                      surface: "zone-viewer",
                    });
                  }}
                  canDelve={delveActions.length > 0}
                  onDelve={() => {
                    const auto = resolveSingleActionDispatch(delveActions, obj);
                    if (auto) {
                      dispatchAction(auto);
                    } else {
                      setPendingAbilityChoice({ objectId: obj.id, actions: delveActions });
                    }
                  }}
                  onTarget={() => dispatchAction({ type: "ChooseTarget", data: { target: { Object: obj.id } } })}
                  onCast={() => handleCast(obj, castActions)}
                />
              );
            })}
          </ScrollableCardStrip>
        )}
      </div>
      <DebugCardContextMenu
        surface="zone-viewer"
        anchorRef={debugMenuAnchorRef}
      />
    </ModalPanelShell>
  );
}

function ZoneCard({
  obj,
  isValidTarget,
  canCast,
  canDelve,
  castTitle,
  hiddenFromViewer,
  showTimeCounter,
  debugInteractionMode,
  onOpenDebugMenu,
  onTarget,
  onCast,
  onDelve,
}: {
  obj: GameObject;
  isValidTarget: boolean;
  canCast: boolean;
  canDelve: boolean;
  castTitle: string;
  hiddenFromViewer: boolean;
  showTimeCounter: boolean;
  debugInteractionMode: boolean;
  onOpenDebugMenu: (
    launcher: HTMLButtonElement,
    x: number,
    y: number,
  ) => void;
  onTarget: () => void;
  onCast: () => void;
  onDelve: () => void;
}) {
  // `hoverProps` owns the long-press → sticky-preview gesture and swallows the
  // click that follows it in the capture phase, so this component needs neither
  // its own useLongPress nor a firedRef guard here.
  const hoverProps = useInspectHoverProps();
  const sleeve = useObjectBack(obj.id);
  const timeCounter = timeCounterOf(useCounterDisplay(obj.id));
  const interactive = debugInteractionMode || isValidTarget || canDelve || canCast;

  const handleClick = useCallback((e: React.MouseEvent<HTMLButtonElement>) => {
    if (debugInteractionMode) {
      e.stopPropagation();
      onOpenDebugMenu(e.currentTarget, e.clientX, e.clientY);
      return;
    }
    if (isValidTarget) { onTarget(); return; }
    if (canDelve) { onDelve(); return; }
    if (canCast) onCast();
  }, [debugInteractionMode, isValidTarget, canDelve, canCast, onOpenDebugMenu, onTarget, onDelve, onCast]);

  const className = `group relative inline-flex shrink-0 rounded-lg transition-transform ${
    interactive ? "cursor-pointer " : ""
  }${
    isValidTarget
      ? CASTABLE_AFFORDANCE_ACTIVE
      : canDelve
        ? "ring-2 ring-cyan-400 shadow-[0_0_14px_4px_rgba(34,211,238,0.55)]"
        : canCast
          ? "hover:scale-[1.03]"
          : "hover:ring-1 hover:ring-white/20"
  }`;
  const content = (
    <>
      {/* Resolve the image via the engine's printed_ref (oracle_id + face)
          like every other object-rendering modal — name-only lookup fails for
          DFC / transformed / back-face cards (e.g. a transformed planeswalker),
          which then falls back to the broken-image div. `faceDown` overrides
          all of that with the shared card-back placeholder (CardImage.tsx)
          whenever this viewer has no look-permission on a face-down exile
          (see `hiddenFromViewer` above) —
          it must NOT be the raw `obj.face_down`, which is also true for the
          legitimate Hideaway/Foretell controller who the engine intends to
          let see the real card. */}
      <CardImage {...objectImageProps(obj)} size="normal" sleeve={sleeve} faceDown={hiddenFromViewer} />
      <AbilityChoiceRing objectId={hiddenFromViewer ? null : obj.id} />
      {showTimeCounter && timeCounter && (
        <CounterTooltip
          type={timeCounter.counter}
          count={timeCounter.count}
          // An interactive card's tap targets, casts or delves it, or opens the
          // debug menu; an inert card's tap does nothing, so a tap opens the
          // counter's explanation instead.
          touch={interactive ? "ignore" : "toggle"}
        >
          <span
            aria-label={String(timeCounter.count)}
            className="absolute -right-1 -top-1 z-20 rounded-full border border-sky-100/70 bg-sky-700 px-1.5 py-0.5 text-xs font-bold leading-none text-white shadow"
          >
            {timeCounter.count}
          </span>
        </CounterTooltip>
      )}
      {canCast && !isValidTarget && (
        <>
          {/* Arena-style purple "playable" affordance — same treatment as the
              ZoneHand castable stack, replacing the per-card "Cast/Play" button
              so castable cards keep their natural size. pointer-events-none lets
              clicks fall through to the card's own onClick (handleCast). */}
          <div className="pointer-events-none absolute inset-0 rounded-lg bg-purple-600/30 transition-colors group-hover:bg-purple-600/10" />
          <div className="pointer-events-none absolute inset-0 rounded-lg ring-2 ring-purple-400/70 shadow-[0_0_12px_3px_rgba(147,51,234,0.5)]" />
        </>
      )}
    </>
  );

  const sharedProps = {
    className,
    title: canCast && !isValidTarget ? castTitle : undefined,
    "data-object-id": hiddenFromViewer ? undefined : obj.id,
    ...hoverProps(obj.id),
  };

  if (!interactive) {
    return <div {...sharedProps}>{content}</div>;
  }

  return (
    <button
      type="button"
      {...sharedProps}
      onClick={handleClick}
    >
      {content}
    </button>
  );
}
