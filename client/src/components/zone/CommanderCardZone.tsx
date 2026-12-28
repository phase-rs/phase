import { CardFoilImage } from "../animation/cardVfx/CardFoilOverlay.tsx";
import { AbilityChoiceRing } from "../card/AbilityChoiceRing.tsx";
import { useCallback, useLayoutEffect, useMemo, useRef, useState } from "react";
import { motion } from "framer-motion";
import { useTranslation } from "react-i18next";

import type { GameObject, PlayerId } from "../../adapter/types.ts";
import { dispatchAction, dispatchActionWithOutcome } from "../../game/dispatch.ts";
import { COMMANDER_ARM_PX, decideCardRelease } from "../../game/cardGesture/release.ts";
import { previewAutomaticManaPayment } from "../../game/manaPaymentPreview.ts";
import { useCardGesture } from "../../hooks/useCardGesture.ts";
import { isCardGestureActive } from "../../game/cardGesture/state.ts";
import { useCardCarry } from "../../animation/cardCarry.ts";
import { useCommanderCastStore } from "../../stores/commanderCastStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { CardCarrySurface } from "../animation/CardCarrySurface.tsx";
import { CommanderCastAffordance } from "../animation/CommanderCastAffordance.tsx";
import { COMMAND_CAST_THEME } from "../../viewmodel/zoneAffordance.ts";
import { UNPLAYABLE_ROSE_EDGE } from "../../animation/unplayableCard.ts";
import { useUnplayableNudge } from "../../hooks/useUnplayableNudge.ts";
import { useCardHover } from "../../hooks/useCardHover.ts";
import { useCardImage } from "../../hooks/useCardImage.ts";
import { useFlightVeil } from "../../hooks/useFlightVeil.ts";
import { useLocalizedCardName } from "../../hooks/useEngineCardData.ts";
import { useIsCompactHeight } from "../../hooks/useIsCompactHeight.ts";
import { getPlayerId, useCanActForWaitingState, usePerspectivePlayerId } from "../../hooks/usePlayerId.ts";
import { useStateDisplay } from "../../hooks/useStateDisplay.ts";
import { objectImageProps } from "../../services/cardImageLookup.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import {
  collectObjectActions,
  deriveActivationAffordances,
  resolveSingleActionDispatch,
} from "../../viewmodel/cardActionChoice.ts";
import { CASTABLE_AFFORDANCE_ACTIVE } from "../../viewmodel/castableAffordance.ts";
import { commandZoneBosses, commandZoneConspiracies, commandZoneLeaders } from "../../viewmodel/commanderColumn.ts";
import { CardArtFallback } from "../card/CardArtFallback.tsx";
import { getCardImageSrcSetProps } from "../card/cardImageSrcSet.ts";
import { ManaCostPips } from "../mana/ManaCostPips.tsx";
import { manaCostToShards } from "../../viewmodel/costLabel.ts";
import { useCommanderReturnTile } from "./useCommanderReturnTile.ts";

/** Five pips and their four 0.5px gaps (ManaCostPips: `xs` 12px, `2xs` 10px). */
const FIVE_XS_PIPS_PX = 5 * 12 + 4 * 0.5;
const FIVE_2XS_PIPS_PX = 5 * 10 + 4 * 0.5;

interface CommanderCardZoneProps {
  playerId: PlayerId;
  /** Split multiplayer overview pane: the card is ~40px wide, so the centered
   *  "Commander" wordmark spans the whole card and hides the cost pips. Drop
   *  the wordmark (the amber frame + dock position + tooltip still mark the
   *  commander) and shrink the pips so the cost reads instead. */
  splitOverview?: boolean;
  /** The page's dock beside the seat strip: a long cost wraps on the card,
   *  below the ribbon, instead of running out over the strip's controls. */
  fitCard?: boolean;
  /** The rail's commander home: the cost sits above the card, wrapped to the card's width, and
   *  the Commander tag takes the card's bottom edge, so neither leaves the card's width or covers
   *  the cost. The card keeps its size; the home grows to hold the cost rows. */
  railHome?: boolean;
  /** While set (the layout is being edited, or the game is reconnecting), the commander takes no
   *  input, and a drag already under way is cancelled. */
  inactive?: boolean;
}

/**
 * Renders commander cards in the command zone as full card images in the
 * right-side zone rail. Shows castability glow when legal to cast and
 * displays effective cost (including commander tax).
 */
export function CommanderCardZone({ playerId, splitOverview = false, fitCard = false, railHome = false, inactive = false }: CommanderCardZoneProps) {
  const gameState = useGameStore((s) => s.gameState);

  const commanders = useMemo(
    () => (gameState ? commandZoneLeaders(gameState, playerId) : []),
    [gameState, playerId],
  );

  if (commanders.length === 0) return null;

  // Lay the leaders out horizontally (commander(s) + any Oathbreaker signature
  // spell, and partner/background pairs) rather than stacking them. A vertical
  // stack doubles the command dock's height, and the middle row is
  // `items-stretch`, so that height propagates to the whole battlefield row and
  // breaks the layout globally. A row keeps the dock one card tall.
  return (
    <div className="flex flex-row items-end gap-1">
      {commanders.map((cmd) => (
        <CommanderCard key={cmd.id} commander={cmd} splitOverview={splitOverview} fitCard={fitCard} railHome={railHome} inactive={inactive} paired={commanders.length > 1} />
      ))}
    </div>
  );
}

function CommanderCard({
  commander,
  splitOverview,
  fitCard,
  railHome,
  inactive,
  paired,
}: {
  commander: GameObject;
  splitOverview: boolean;
  fitCard: boolean;
  railHome: boolean;
  inactive: boolean;
  paired: boolean;
}) {
  const { t } = useTranslation("game");
  const isSignatureSpell = commander.signature_spell != null;
  const displayName = useLocalizedCardName(commander.name) ?? commander.name;
  const isCompactHeight = useIsCompactHeight();
  const cardSize = usePreferencesStore((s) => s.cardSize);
  const legalActionsByObject = useGameStore((s) => s.legalActionsByObject);
  const effectiveCost = useGameStore(
    (s) => s.spellCosts[String(commander.id)],
  );
  const inspectObject = useUiStore((s) => s.inspectObject);
  const setPendingAbilityChoice = useUiStore((s) => s.setPendingAbilityChoice);
  // Canonical art path (services/cardImageLookup): resolve by the engine's
  // `printed_ref.oracle_id` + face name, exactly as every other object surface
  // (PermanentCard, StackEntry, GraveyardPile, CardPreview) does. The bare
  // `commander.name` lookup this replaced is documented as the legacy fallback
  // for objects carrying no `printed_ref` — command-zone leaders always carry
  // one — and it indexes faces numerically, so a leader whose active face is
  // not Scryfall's front resolved to the wrong face's art.
  const imageProps = objectImageProps(commander);
  const { src, isLoading, rungs, advanceFailedSource, ownerFace } = useCardImage(imageProps.cardName, {
    size: "normal",
    faceIndex: imageProps.faceIndex,
    isToken: imageProps.isToken,
    tokenFilters: imageProps.tokenFilters,
    tokenImageRef: imageProps.tokenImageRef,
    oracleId: imageProps.oracleId,
    faceName: imageProps.faceName,
    ownerPrinting: imageProps.ownerPrinting,
  });
  const { handlers: hoverHandlers, firedRef } = useCardHover(commander.id);
  const tax = commander.commander_tax ?? 0;

  // Engine authority (GameAction::source_object): both CastSpell (cast from the
  // command zone) and ActivateNinjutsu (commander ninjutsu, CR 702.49d) anchor
  // to this commander's id, so the map lookup surfaces every action the engine
  // legally offers for it — no client-side legality inference.
  const commanderActions = useMemo(
    () => collectObjectActions(legalActionsByObject, commander.id),
    [legalActionsByObject, commander.id],
  );
  const castAction = useMemo(
    () => commanderActions.find((a) => a.type === "CastSpell") ?? null,
    [commanderActions],
  );
  const ninjutsuActions = useMemo(
    () => commanderActions.filter((a) => a.type === "ActivateNinjutsu"),
    [commanderActions],
  );

  // THE single authority — the same one the emblem chip adopts one file over.
  // `castAction !== null` / `ninjutsuActions.length > 0` were raw-bucket tests
  // with NEITHER a `WaitingFor` gate NOR a seat gate, and `PlayerArea` renders a
  // `<CommanderCardZone playerId={opponentId}/>` from the same `CommandDock`
  // subtree for every seat. In local/AI mode `legalActionsByObject` is computed
  // for the STATE's priority player rather than the viewer, so an opponent's
  // commander chip was clickable — and dispatched — from this seat.
  //
  // Only the non-mana ring is consulted: CastSpell and ActivateNinjutsu are both
  // non-mana, so CR 113.3b ("whenever they have priority") is the whole gate.
  // The mana ring would be dead weight here — a command-zone card publishes no
  // mana action — and consulting it would re-open the cast affordance during a
  // cost-payment prompt.
  const waitingFor = useGameStore((s) => s.waitingFor);
  const objects = useGameStore((s) => s.gameState?.objects);
  const canActForWaitingState = useCanActForWaitingState();
  const { priorityPauseLit } = useStateDisplay();
  const affordances = useMemo(
    () =>
      deriveActivationAffordances(waitingFor, canActForWaitingState, legalActionsByObject, objects),
    [waitingFor, canActForWaitingState, legalActionsByObject, objects],
  );
  const activationOffered = affordances.activatableObjectIds.has(commander.id);

  const canCast = activationOffered && castAction !== null;
  const canNinjutsu = activationOffered && ninjutsuActions.length > 0;

  // CR 702.49d: commander ninjutsu returns an unblocked attacker and puts this
  // commander onto the battlefield tapped and attacking. The engine emits one
  // ActivateNinjutsu per returnable attacker; route through the shared dispatch
  // authority so a lone option fires only when confirmation is off, mirroring
  // hand-zone ninjutsu (PlayerHand.playCard).
  const activateNinjutsu = () => {
    const auto = resolveSingleActionDispatch(ninjutsuActions, commander);
    if (auto) {
      dispatchAction(auto);
    } else {
      setPendingAbilityChoice({ objectId: commander.id, actions: ninjutsuActions });
    }
  };
  const displayCost = effectiveCost ?? commander.mana_cost;
  // Up to four symbols fit in one row; a longer cost in the raised dock wraps.
  const wrapCost = fitCard && displayCost != null && manaCostToShards(displayCost).length > 4;
  // A Small card fits only three 12px symbols a row, which leaves the name no room below them.
  const tightCost = wrapCost && cardSize === "small";
  // Keep long localized labels inside the raised dock's gutter. Give up
  // padding first on narrow faces. Keep the tax amount outside the ellipsis.
  // Partners share the gap. A single label can extend into the widget's
  // 0.25rem padding on each side, which does not grow with chrome zoom.
  const ribbon = fitCard
    ? `w-max truncate px-[clamp(1px,50%_-_23px,6px)] ${paired ? "max-w-full" : "max-w-[calc(100%_+_min(8px,0.5rem)/var(--screen-scale,1))]"}`
    : "px-1.5";
  const taxLabel = t("zone.tax", { tax });
  const amount = `+${tax}`;
  // canCast is engine-authoritative: the action is in legalActions only when
  // priority + mana + timing all permit the cast. Reuse it as the drag gate
  // rather than threading a separate hasPriority check through.
  const manaPaymentPreviewRequestId = useRef(0);
  const startManaPaymentPreview = useCallback(() => {
    const requestId = ++manaPaymentPreviewRequestId.current;
    if (!castAction) {
      useGameStore.getState().clearManaPaymentPreview();
      return;
    }

    void previewAutomaticManaPayment(castAction, getPlayerId())
      .then((sourceIds) => {
        const store = useGameStore.getState();
        if (manaPaymentPreviewRequestId.current !== requestId) return;
        if (sourceIds === null) {
          store.clearManaPaymentPreview();
        } else {
          store.setManaPaymentPreviewSourceIds(sourceIds);
        }
      })
      .catch(() => {
        if (manaPaymentPreviewRequestId.current === requestId) {
          useGameStore.getState().clearManaPaymentPreview();
        }
      });
  }, [castAction]);
  const stopManaPaymentPreview = useCallback(() => {
    manaPaymentPreviewRequestId.current += 1;
    useGameStore.getState().clearManaPaymentPreview();
  }, []);
  // The gesture's `disabled` also cancels a drag already under way (a reconnect that starts mid-drag).
  const interactionDisabled = useUiStore((s) => s.boardChoiceLayerActive) || inactive;
  // One gesture: upward and vertically dominant only (80 px), re-read at
  // release, so a drag that returns below the band casts nothing. The click
  // path (inspect / ninjutsu) and double-click cast are untouched.
  // Only the viewer's own command zone answers a refused drag or click; an
  // opponent's commander is there to be inspected.
  const ownCommander = commander.owner === usePerspectivePlayerId();
  const { rose: refusalRose, nudge, roseShadow } = useUnplayableNudge();
  const nudgeRef = useRef<HTMLDivElement>(null);
  const carry = useCardCarry();
  const castLook = isSignatureSpell ? "signature" : "commander";
  const theme = COMMAND_CAST_THEME[castLook];
  const frameRef = useRef<HTMLDivElement>(null);
  useCommanderReturnTile(frameRef, commander);
  const burstEpoch = useRef(0);
  const flightHidden = useFlightVeil(commander.id, "Command");
  const gesture = useCardGesture<HTMLButtonElement>({
    objectId: commander.id,
    source: "commander",
    carry,
    draggable: !interactionDisabled && (canCast || ownCommander),
    playable: canCast,
    disabled: interactionDisabled,
    restY: () => 0,
    decide: ({ offset }) => decideCardRelease({
      source: "commander",
      offset,
      insideHand: false,
      reorderAllowed: false,
      eligible: canCast,
      disabled: interactionDisabled,
    }),
    commitPlay: async () => {
      if (!castAction) return { status: "superseded", cause: "abandoned" };
      // This rect is local to the spark; no travel animation consumes it.
      // As in the reference, this is an acknowledgement spark, not the
      // engine-event flight. Payment can continue after acknowledgement.
      const rect = carry.enabled
        ? frameRef.current?.querySelector("[data-card-carry]")?.getBoundingClientRect()
        : undefined;
      const epoch = burstEpoch.current;
      const { gameSessionGeneration, pendingUndoId, rewindCount } = useGameStore.getState();
      const outcome = await dispatchActionWithOutcome(castAction);
      const current = useGameStore.getState();
      if (outcome.status === "applied" && rect && rect.width > 0 && rect.height > 0
        && burstEpoch.current === epoch
        && current.gameSessionGeneration === gameSessionGeneration
        && current.pendingUndoId === pendingUndoId
        && current.rewindCount === rewindCount
        && usePreferencesStore.getState().animationSpeedMultiplier > 0) {
        useCommanderCastStore.getState().show({
          left: rect.left, top: rect.top, width: rect.width, height: rect.height, look: castLook,
        });
      }
      return outcome;
    },
    onLift: () => {
      burstEpoch.current += 1;
      frameRef.current?.style.setProperty("--commander-cast-progress", "0");
      if (canCast) startManaPaymentPreview();
    },
    onSample: ({ offset }) => {
      frameRef.current?.style.setProperty(
        "--commander-cast-progress",
        String(Math.min(1, Math.max(0, -offset.y / COMMANDER_ARM_PX))),
      );
    },
    onRelease: stopManaPaymentPreview,
    onCancel: stopManaPaymentPreview,
  });
  const roseEdge = ownCommander && (
    gesture.refusing || (!(canCast || canNinjutsu) && (gesture.armed || refusalRose))
  );
  const castArmed = canCast && gesture.armed && !gesture.refusing;
  const castActive = isCardGestureActive(gesture.phase) && !gesture.refusing;

  // In the rail's home the cost sits above the card, unless that would raise the home into an
  // opponent's half above it (short screens): then it sits on the card's top area instead.
  const [costOnCard, setCostOnCard] = useState(false);
  const costRowRef = useRef<HTMLDivElement>(null);
  const costRowHeight = useRef(0);
  const costOnCardRef = useRef(false);
  useLayoutEffect(() => {
    if (!railHome || !displayCost) return;
    let frame = 0;
    const measure = () => {
      frame = 0;
      const cardBox = frameRef.current?.getBoundingClientRect();
      if (!cardBox?.height) return;
      const row = costRowRef.current?.getBoundingClientRect();
      // The card never moves between the two places (the home grows upward from a fixed bottom),
      // so the row's last measured height tells where the home's top would be.
      if (row?.height) costRowHeight.current = row.height;
      const gap = 7 * (Number.parseFloat(getComputedStyle(frameRef.current!).getPropertyValue("--screen-scale")) || 1);
      // With the cost on the card the room kept under the card for the tag goes too, so the card
      // sits that much lower. The outline's own top padding narrows to fit (CommanderRailTab).
      const top = cardBox.top - (costOnCardRef.current ? gap : 0) - costRowHeight.current - gap;
      // The owner's own half is below; any other seat's half above is an opponent's.
      const owner = String(commander.owner);
      let floor = -Infinity;
      for (const surface of document.querySelectorAll<HTMLElement>("[data-play-surface]")) {
        if (surface.getAttribute("data-play-surface") === owner) continue;
        const box = surface.getBoundingClientRect();
        if (box.left < cardBox.right && box.right > cardBox.left && box.top < cardBox.top) floor = Math.max(floor, box.bottom);
      }
      costOnCardRef.current = top < floor;
      setCostOnCard(top < floor);
    };
    const schedule = () => { frame ||= requestAnimationFrame(measure); };
    const resized = new ResizeObserver(schedule);
    resized.observe(document.documentElement);
    if (frameRef.current) resized.observe(frameRef.current);
    for (const surface of document.querySelectorAll("[data-play-surface]")) resized.observe(surface);
    measure();
    return () => {
      resized.disconnect();
      cancelAnimationFrame(frame);
    };
  }, [railHome, displayCost, commander.owner]);

  const card = (
    <div
      ref={frameRef}
      // A leader in hand stays above one still on its way home.
      className={`relative ${castActive ? "z-20" : gesture.phase !== "Idle" ? "z-10" : ""}`}
      style={{ width: "var(--card-w)", height: "var(--card-h)" }}
      data-commander-cast-frame={commander.id}
      data-command-card-carried={gesture.phase !== "Idle" || undefined}
      // A refusal without motion has already snapped home while its rose edge still shows.
      data-command-card-home={(gesture.refusing && !carry.enabled) || undefined}
    >
    <CommanderCastAffordance
      active={castActive}
      armed={gesture.armed}
      allowed={canCast}
      look={castLook}
      cost={effectiveCost}
      tax={tax}
      calm={!carry.enabled}
    />
    <motion.button
      type="button"
      ref={gesture.scope}
      {...hoverHandlers}
      onClick={(e: React.MouseEvent) => {
        if (e.detail !== 0 && firedRef.current) return;
        if (useUiStore.getState().debugInteractionMode) {
          e.stopPropagation();
          useUiStore.getState().openDebugContextMenu({
            objectId: commander.id,
            x: e.clientX,
            y: e.clientY,
            surface: "game",
          });
          return;
        }
        // Commander ninjutsu is a click affordance (unlike drag-to-cast): a
        // legal ActivateNinjutsu takes precedence over inspecting the card.
        if (canNinjutsu) {
          activateNinjutsu();
          return;
        }
        if (ownCommander && !canCast) nudge(nudgeRef.current);
        inspectObject(commander.id);
      }}
      onDoubleClick={canCast && !interactionDisabled ? () => {
        dispatchAction(castAction);
      } : undefined}
      {...gesture.surface}
      whileDrag={{ cursor: "grabbing" }}
      data-object-id={commander.id}
      data-command-card={commander.id}
      data-commander-return-place=""
      // Tall portrait layouts cap --card-base in index.css. Keep the raised
      // card’s cost, badges and fallback name on that same scale inside the card.
      className={`group relative ${fitCard ? "[@media(max-aspect-ratio:10/11)]:[--screen-scale:1]" : ""} ${
        canCast ? "cursor-grab" : canNinjutsu ? "cursor-pointer" : "cursor-default"
      }`}
      title={
        canCast
          ? isSignatureSpell
            ? tax > 0
              ? t("zone.castSignatureSpellTax", { name: displayName, tax })
              : t("zone.castSignatureSpell", { name: displayName })
            : tax > 0
              ? t("zone.castCommanderTax", { name: displayName, tax })
              : t("zone.castCommander", { name: displayName })
          : canNinjutsu
            ? t("zone.ninjutsuCommander", { name: displayName })
            : isSignatureSpell
              ? tax > 0
                ? t("zone.signatureSpellTitleTax", { name: displayName, tax })
                : t("zone.signatureSpellTitle", { name: displayName })
              : tax > 0
                ? t("zone.commanderTitleTax", { name: displayName, tax })
                : t("zone.commanderTitle", { name: displayName })
      }
      style={{ width: "100%", height: "100%", visibility: flightHidden ? "hidden" : undefined }}
    >
      <CardCarrySurface carry={carry}>
      <AbilityChoiceRing objectId={commander.id} />
      {/* Card image */}
      <motion.div
        ref={nudgeRef}
        className={`relative h-full w-full overflow-hidden rounded-lg border shadow-md ${castArmed ? theme.armed : theme.border} ${roseEdge ? UNPLAYABLE_ROSE_EDGE : ""}`}
        style={{ boxShadow: roseEdge ? (gesture.refusing ? gesture.roseShadow : roseShadow) : "" }}
      >
        {/* Three-state art contract, mirroring StackEntry: a pulsing skeleton
            while resolution is in flight, the shared name tile only once we know
            there is no art, then the image. Collapsing the first two — the bare
            name tile stood in for BOTH — made the multi-second
            `scryfall-data.json` fetch look like permanently broken commander
            art, which is how it got reported. */}
        <div className="relative h-full w-full" data-commander-return-art={isLoading ? "loading" : ""}>
          {isLoading ? (
            <div className="h-full w-full animate-pulse bg-gray-700" />
          ) : src ? (
            <CardFoilImage
              ownerFace={ownerFace}
              foilObjectId={commander.id}
              src={src}
              {...getCardImageSrcSetProps(src, rungs)}
              alt={displayName}
              className="h-full w-full object-cover"
              draggable={false}
              onError={() => advanceFailedSource?.(src)}
            />
          ) : (
            /* `artCrop` centres and wraps the name; `fullCard` top-aligns and
               truncates it, which this tile is too narrow to read. */
            <CardArtFallback
              name={displayName}
              variant="artCrop"
              // A wrapped cost, or one lowered under the tax badge, takes the card's upper part, so the name sits at the
              // bottom, on one line, above the badge on the bottom edge (the Commander tag, or the tax where a split pane
              // leaves the tag out).
              className={`h-full w-full ${wrapCost || (tax > 0 && !splitOverview) ? `[&>div]:justify-end [&_[role=img]]:truncate ${!splitOverview || tax > 0 ? (tightCost ? "[&>div]:pb-1.5" : "[&>div]:pb-2") : ""} ${tightCost ? "[&_[role=img]]:leading-[10px]" : ""}` : ""}`}
            />
          )}
        </div>

        {/* Translucent overlay — amber tint, lighter when actionable (castable
            or commander-ninjutsu available) */}
        <div
          className={`absolute inset-0 transition-colors ${
            canCast || canNinjutsu
              ? theme.tint
              : "bg-gray-900/50"
          }`}
        />
      </motion.div>

      {/* Commander badge — omitted in split panes where it would blanket the
          card and hide the cost pips. It holds the card's bottom edge, in every
          seat as in the rail's home, so the cost pips keep the top one. */}
      {!splitOverview && (
        <div className={`game-scaled-chrome absolute -bottom-1 left-1/2 z-10 -translate-x-1/2 whitespace-nowrap rounded-sm ${ribbon} py-px text-[8px] font-bold shadow ${theme.badge}`}>
          {isSignatureSpell ? t("zone.signatureSpell") : t("zone.commander")}
        </div>
      )}

      {/* Actionable glow ring — castable or commander-ninjutsu available */}
      {(canCast || canNinjutsu) && priorityPauseLit && !gesture.refusing && (
        <div className={`absolute inset-0 rounded-lg ${CASTABLE_AFFORDANCE_ACTIVE}`} />
      )}

      {/* Commander tax badge — nowrap: the absolute box is clamped to the
          card's width, so on narrow cards "Tax: +N" would otherwise break
          into two lines; centered overhang beats a wrapped pill. */}
      {tax > 0 && (
        <div
          data-commander-return-tax=""
          // The tag holds the bottom edge, so the tax takes the top one; a split pane, which leaves the tag out,
          // keeps the tax at the bottom, clear of the cost pips.
          className={`game-scaled-chrome absolute ${splitOverview && !railHome ? "-bottom-1" : "-top-1"} left-1/2 z-10 -translate-x-1/2 whitespace-nowrap rounded-sm py-px font-bold shadow ${theme.tax} ${
            splitOverview ? "px-1 text-[7px]" : `${ribbon} text-[8px]`
          }`}
        >
          {fitCard && taxLabel.endsWith(amount) ? (
            <span className="flex">
              <span className="truncate whitespace-pre">{taxLabel.slice(0, -amount.length)}</span>
              <span className="shrink-0">{amount}</span>
            </span>
          ) : taxLabel}
        </div>
      )}

      {/* Effective mana cost (includes tax) */}
      {displayCost && railHome && costOnCard && (
        // On the card's top area, under the tax badge on its top edge and clear of the Commander
        // tag on its bottom edge: main's pip size, five to a row at most, inside the card's width.
        <div className="pointer-events-none absolute inset-x-[4%] top-[10px] z-10 flex justify-center" data-commander-cost-on-card="">
          <div className="game-scaled-chrome" style={{ maxWidth: `min(calc(var(--card-w) * 0.92 / var(--screen-scale, 1)), ${FIVE_XS_PIPS_PX}px)` }}>
            <ManaCostPips
              cost={displayCost}
              isReduced={false}
              size="xs"
              className="[&>div]:flex-wrap [&>div]:justify-center [&_[data-mana-cost-backdrop]]:inset-x-0 [&_[data-mana-cost-backdrop]]:rounded-lg"
            />
          </div>
        </div>
      )}
      {displayCost && !railHome && (
        <ManaCostPips
          cost={displayCost}
          isReduced={false}
          size={splitOverview || isCompactHeight || tightCost ? "2xs" : "xs"}
          className={`game-scaled-chrome absolute right-[4%] ${wrapCost ? `top-[10px] [&>div]:flex-wrap [&>div]:justify-end [&_[data-mana-cost-backdrop]]:rounded-lg ${tightCost ? "[&_[data-mana-cost-backdrop]]:bottom-0" : ""}` : tax > 0 && !splitOverview ? "top-[10px]" : "top-[2%]"}`}
        />
      )}
      </CardCarrySurface>
    </motion.button>
    </div>
  );
  if (!railHome) return card;
  // Main's pip size, five to a row at most and never wider than the card (the zoomed row is sized
  // back to the card's width), centred
  // above the card with room for the tax badge on the card's top edge, and room below the card
  // for the Commander tag that overhangs its bottom edge.
  return (
    <div
      className="flex flex-col items-center"
      style={{ gap: "calc(7px * var(--screen-scale, 1))", paddingBottom: costOnCard ? 0 : "calc(7px * var(--screen-scale, 1))" }}
      data-commander-cost-above=""
    >
      {displayCost && !costOnCard && <div ref={costRowRef} className="game-scaled-chrome" style={{ width: `min(calc(var(--card-w) / var(--screen-scale, 1)), ${isCompactHeight ? FIVE_2XS_PIPS_PX : FIVE_XS_PIPS_PX}px)` }}>
        <ManaCostPips
          cost={displayCost}
          isReduced={false}
          size={isCompactHeight ? "2xs" : "xs"}
          className="[&>div]:flex-wrap [&>div]:justify-center [&_[data-mana-cost-backdrop]]:inset-x-0 [&_[data-mana-cost-backdrop]]:rounded-lg"
        />
      </div>}
      {card}
    </div>
  );
}

interface ConspiracyCardZoneProps {
  playerId: PlayerId;
  splitOverview?: boolean;
}

/**
 * CR 905: Renders conspiracy cards in the command zone.
 * Displays a "Conspiracy" badge, handles inspection, and exposes the
 * CR 702.106c / CR 116.2j special action to turn face-down hidden-agenda
 * conspiracies face up.
 */
export function ConspiracyCardZone({ playerId, splitOverview = false }: ConspiracyCardZoneProps) {
  const gameState = useGameStore((s) => s.gameState);

  const conspiracies = useMemo(
    () => (gameState ? commandZoneConspiracies(gameState, playerId) : []),
    [gameState, playerId],
  );

  if (conspiracies.length === 0) return null;

  return (
    <div className="flex flex-row items-end gap-1">
      {conspiracies.map((conspiracy) => (
        <ConspiracyCard key={conspiracy.id} conspiracy={conspiracy} splitOverview={splitOverview} />
      ))}
    </div>
  );
}

function ConspiracyCard({
  conspiracy,
  splitOverview,
}: {
  conspiracy: GameObject;
  splitOverview: boolean;
}) {
  const { t } = useTranslation("game");
  const displayName = useLocalizedCardName(conspiracy.name) ?? conspiracy.name;
  const legalActionsByObject = useGameStore((s) => s.legalActionsByObject);
  const inspectObject = useUiStore((s) => s.inspectObject);

  const imageProps = objectImageProps(conspiracy);
  const { src, isLoading, rungs, advanceFailedSource, ownerFace } = useCardImage(imageProps.cardName, {
    size: "normal",
    faceIndex: imageProps.faceIndex,
    isToken: imageProps.isToken,
    tokenFilters: imageProps.tokenFilters,
    tokenImageRef: imageProps.tokenImageRef,
    oracleId: imageProps.oracleId,
    faceName: imageProps.faceName,
    ownerPrinting: imageProps.ownerPrinting,
  });
  const { handlers: hoverHandlers, firedRef } = useCardHover(conspiracy.id);

  const conspiracyActions = useMemo(
    () => collectObjectActions(legalActionsByObject, conspiracy.id),
    [legalActionsByObject, conspiracy.id],
  );
  const turnFaceUpAction = useMemo(
    () => conspiracyActions.find((a) => a.type === "TurnFaceUp") ?? null,
    [conspiracyActions],
  );

  const waitingFor = useGameStore((s) => s.waitingFor);
  const objects = useGameStore((s) => s.gameState?.objects);
  const canActForWaitingState = useCanActForWaitingState();
  const affordances = useMemo(
    () =>
      deriveActivationAffordances(waitingFor, canActForWaitingState, legalActionsByObject, objects),
    [waitingFor, canActForWaitingState, legalActionsByObject, objects],
  );
  const activationOffered = affordances.activatableObjectIds.has(conspiracy.id);
  const canTurnFaceUp = activationOffered && turnFaceUpAction !== null;

  return (
    <motion.button
      type="button"
      {...hoverHandlers}
      onClick={(e) => {
        if (firedRef.current) return;
        if (useUiStore.getState().debugInteractionMode) {
          e.stopPropagation();
          useUiStore.getState().openDebugContextMenu({
            objectId: conspiracy.id,
            x: e.clientX,
            y: e.clientY,
            surface: "game",
          });
          return;
        }
        if (canTurnFaceUp && turnFaceUpAction) {
          dispatchAction(turnFaceUpAction);
          return;
        }
        inspectObject(conspiracy.id);
      }}
      data-object-id={conspiracy.id}
      className={`group relative ${canTurnFaceUp ? "cursor-pointer" : "cursor-default"}`}
      title={
        canTurnFaceUp
          ? t("zone.turnFaceUp", { name: displayName })
          : t("zone.conspiracyTitle", { name: displayName })
      }
      style={{ width: "var(--card-w)", height: "var(--card-h)" }}
    >
      {/* Card image */}
      <div className="relative h-full w-full overflow-hidden rounded-lg border border-purple-400/60 shadow-md">
        {isLoading ? (
          <div className="h-full w-full animate-pulse bg-gray-700" />
        ) : src ? (
          <CardFoilImage
            ownerFace={ownerFace}
            foilObjectId={conspiracy.id}
            src={src}
            {...getCardImageSrcSetProps(src, rungs)}
            alt={displayName}
            className="h-full w-full object-cover"
            draggable={false}
            onError={() => advanceFailedSource?.(src)}
          />
        ) : (
          <CardArtFallback name={displayName} variant="artCrop" className="h-full w-full" />
        )}

        <div
          className={`absolute inset-0 transition-colors ${
            canTurnFaceUp ? "bg-purple-600/20 group-hover:bg-purple-600/5" : "bg-gray-900/50"
          }`}
        />
      </div>

      {/* Conspiracy badge */}
      {!splitOverview && (
        <div className="game-scaled-chrome absolute -top-1 left-1/2 z-10 -translate-x-1/2 whitespace-nowrap rounded-sm bg-purple-800 px-1.5 py-px text-[8px] font-bold text-purple-100 shadow">
          {t("zone.conspiracy")}
        </div>
      )}

      {/* Actionable glow ring */}
      {canTurnFaceUp && (
        <div className={`absolute inset-0 rounded-lg ${CASTABLE_AFFORDANCE_ACTIVE}`} />
      )}
    </motion.button>
  );
}

interface BossCardZoneProps {
  playerId: PlayerId;
  splitOverview?: boolean;
}

/**
 * Renders this Horde seat's deployed Bosses in the command zone — the live
 * stage's Boss cards with their own token art, so every deployed Boss
 * (including the second and third of a multi-Boss stage) is visible, not
 * just the seat portrait's representative. The engine selects the set
 * (`derived.horde.deployed_boss_ids`); the face-down Boss pile never renders.
 * Display-only: grafted Boss abilities are statics and triggers, and Bosses
 * cannot be cast, so no action affordances apply.
 */
export function BossCardZone({ playerId, splitOverview = false }: BossCardZoneProps) {
  const gameState = useGameStore((s) => s.gameState);

  const bosses = useMemo(
    () => (gameState ? commandZoneBosses(gameState, playerId) : []),
    [gameState, playerId],
  );

  if (bosses.length === 0) return null;

  return (
    <div className="flex flex-row items-end gap-1">
      {bosses.map((boss) => (
        <BossCard key={boss.id} boss={boss} splitOverview={splitOverview} />
      ))}
    </div>
  );
}

function BossCard({
  boss,
  splitOverview,
}: {
  boss: GameObject;
  splitOverview: boolean;
}) {
  const { t } = useTranslation("game");
  const displayName = useLocalizedCardName(boss.name) ?? boss.name;
  const inspectObject = useUiStore((s) => s.inspectObject);
  const imageProps = objectImageProps(boss);
  const { src, isLoading, rungs, advanceFailedSource, ownerFace } = useCardImage(imageProps.cardName, {
    size: "normal",
    faceIndex: imageProps.faceIndex,
    isToken: imageProps.isToken,
    tokenFilters: imageProps.tokenFilters,
    tokenImageRef: imageProps.tokenImageRef,
    oracleId: imageProps.oracleId,
    faceName: imageProps.faceName,
    ownerPrinting: imageProps.ownerPrinting,
  });
  const { handlers: hoverHandlers, firedRef } = useCardHover(boss.id);

  return (
    <motion.button
      type="button"
      {...hoverHandlers}
      onClick={(e) => {
        if (firedRef.current) return;
        if (useUiStore.getState().debugInteractionMode) {
          e.stopPropagation();
          useUiStore.getState().openDebugContextMenu({
            objectId: boss.id,
            x: e.clientX,
            y: e.clientY,
            surface: "game",
          });
          return;
        }
        inspectObject(boss.id);
      }}
      data-object-id={boss.id}
      className="group relative cursor-default"
      title={t("zone.bossTitle", { name: displayName })}
      style={{ width: "var(--card-w)", height: "var(--card-h)" }}
    >
      {/* Card image */}
      <div className="relative h-full w-full overflow-hidden rounded-lg border border-rose-400/60 shadow-md">
        {isLoading ? (
          <div className="h-full w-full animate-pulse bg-gray-700" />
        ) : src ? (
          <CardFoilImage
            ownerFace={ownerFace}
            foilObjectId={boss.id}
            src={src}
            {...getCardImageSrcSetProps(src, rungs)}
            alt={displayName}
            className="h-full w-full object-cover"
            draggable={false}
            onError={() => advanceFailedSource?.(src)}
          />
        ) : (
          <CardArtFallback name={displayName} variant="artCrop" className="h-full w-full" />
        )}

        <div className="absolute inset-0 bg-gray-900/50 transition-colors" />
      </div>

      {/* Boss badge */}
      {!splitOverview && (
        <div className="game-scaled-chrome absolute -top-1 left-1/2 z-10 -translate-x-1/2 whitespace-nowrap rounded-sm bg-rose-800 px-1.5 py-px text-[8px] font-bold text-rose-100 shadow">
          {t("zone.boss")}
        </div>
      )}
    </motion.button>
  );
}
