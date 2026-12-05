import { CardFoilImage } from "../animation/cardVfx/CardFoilOverlay.tsx";
import { useRef, useState, type CSSProperties, type FocusEvent, type KeyboardEvent } from "react";

import { motion } from "framer-motion";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";

import { CardArtFallback } from "../card/CardArtFallback.tsx";
import { UnimplementedMechanicsBadge } from "../card/UnimplementedMechanicsBadge.tsx";
import { useCardImage } from "../../hooks/useCardImage.ts";
import { useFlightVeil } from "../../hooks/useFlightVeil.ts";
import { useIsMobile } from "../../hooks/useIsMobile.ts";
import { useLongPress } from "../../hooks/useLongPress.ts";
import { useLocalizedCardContent } from "../../hooks/useLocalizedCardContent.ts";
import { CardTextReference } from "../card/CardTextReference.tsx";
import { useCanActForWaitingState, usePlayerId } from "../../hooks/usePlayerId.ts";
import { useSeatColor } from "../../hooks/useSeatColor.ts";
import { dispatchAction } from "../../game/dispatch.ts";
import { objectImageProps } from "../../services/cardImageLookup.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { getPlayerDisplayName, useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { getWaitingForObjectChoiceIds } from "../../viewmodel/gameStateView.ts";
import { formatStackAbilityKind } from "../../utils/formatStackAbilityKind.ts";
import { renderDescription } from "../../utils/description.ts";
import { stackEntryDescription } from "../../utils/stackEntryDescription.ts";
import { triggerArrival } from "./triggerArrival.ts";
import {
  STACK_ABILITY_RAIL_WIDTH_PX, stackFanStepPx, stackNameTagFontPx, stackNameTagHitHeightPx, stackNameTagHitTopPx,
  stackNameTagMaxWidthPx, stackNameTagPadXPx, stackNameTagPillHeightPx, stackNameTagTopPx,
  stackNameTitleFontPx,
} from "./stackLayout.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { ManaCostPips } from "../mana/ManaCostPips.tsx";
import { getCardImageSrcSetProps } from "../card/cardImageSrcSet.ts";
import { PopoverMenu } from "../menu/PopoverMenu.tsx";
import { YieldMuteIcon } from "./YieldMuteIcon.tsx";
import { TriggerContextLabel } from "./TriggerContextLabel.tsx";
import { RichLabel } from "../mana/RichLabel.tsx";
import type {
  ObjectId,
  StackEntry as StackEntryType,
  StackEntryDisplay,
  StackPaidFactView,
} from "../../adapter/types.ts";

interface StackEntryProps {
  entry: StackEntryType;
  index: number;
  isTop: boolean;
  isPending?: boolean;
  /** The row above is an ability: its raised card covers the top of this row, so a spell's target starts below it. */
  followsAbility?: boolean;
  cardSize: { width: number; height: number };
  style?: CSSProperties;
  onHoverChange?: (hovered: boolean) => void;
  /** Keyboard focus is independent of pointer hover, including portal return. */
  onFocusChange?: (focused: boolean) => void;
  /**
   * Pacing multiplier for the stagger delay, sourced from the engine's
   * StackPressure (see utils/stackPressure.ts). 1.0 = Normal, 0 = Instant
   * (mount animation skipped). Defaults to 1.0 so callers that haven't
   * plumbed pressure keep the prior behavior.
   */
  pacingMultiplier?: number;
  /**
   * Engine-authored coalesce count (from `stack_display_groups`). When > 1,
   * renders a ×N badge on the representative card. Defaults to 1 so callers
   * that don't proxy group data keep the prior per-entry rendering.
   */
  groupCount?: number;
  /**
   * The engine-selected object identity for a compact coalesced group. The
   * visible card remains `entry`; choice membership and dispatch use this id.
   */
  choiceObjectId?: ObjectId;
  /** All object identities represented by a compact group. */
  groupedObjectIds?: ObjectId[];
  details?: StackEntryDisplay;
  /** Touch/pen inspection pins this entry's target arcs, independently of hover. */
  onTap?: () => void;
}

export function StackEntry({ entry, choiceObjectId = entry.id, groupedObjectIds, index, isTop, isPending, followsAbility = false, cardSize, style, onHoverChange, onFocusChange, pacingMultiplier = 1, groupCount = 1, details, onTap }: StackEntryProps) {
  const { t } = useTranslation(["game", "common"]);
  const isMobile = useIsMobile();
  const playerId = usePlayerId();
  const lastPointerType = useRef<string | null>(null);
  const [showControllerName, setShowControllerName] = useState(false);
  const objects = useGameStore((s) => s.gameState?.objects);
  const waitingFor = useGameStore((s) => s.waitingFor);
  const canActForWaitingState = useCanActForWaitingState();
  const pendingCast = useGameStore((s) => s.gameState?.pending_cast);
  // CR 701.20a: engine-authored names of the cards this entry keeps revealed.
  const revealedCards = useGameStore(
    (s) => s.gameState?.derived?.stack_revealed_cards?.[entry.id],
  );
  const inspectObject = useUiStore((s) => s.inspectObject);
  // A spell's stack entry id is its object id, so a card flight veils the
  // entry by that id.
  const flightHidden = useFlightVeil(entry.id);

  const setPreviewSticky = useUiStore((s) => s.setPreviewSticky);
  const priorityYields = useGameStore((s) => s.gameState?.priority_yields);
  // CR 117.3d: a triggered ability can be pre-committed to auto-pass priority via
  // the always-visible yield pill rendered below (the menu it opens dispatches
  // SetPriorityYield through PopoverMenu). Long-press stays uniformly bound to
  // inspect-and-pin for every entry, so it never competes with the mobile
  // card-preview gesture and the yield control isn't a hidden gesture.
  const {
    handlers: { onPointerDown: onLongPressPointerDown, ...longPressHandlers },
    firedRef: longPressFired,
  } = useLongPress(() => {
    inspectObject(entry.source_id);
    setPreviewSticky(true);
    onHoverChange?.(true);
  });

  const sourceObj = objects?.[entry.source_id];
  // Prefer the engine-pre-resolved source name on triggered abilities (so the
  // display layer doesn't dereference ObjectId -> GameObject -> name itself).
  // Fall back to the objects map for spells/activated entries that don't carry
  // a captured name.
  //
  // There is deliberately NO last-resort literal here. This line used to end in
  // `|| "Unknown"` for the rule-defined sourceless abilities this engine
  // constructs (CR 725.2 monarch, CR 726.2 initiative, CR 728.1 rad counters,
  // and CR 702.179d speed). CR 113.7 defines an ability's source; CR 113.8
  // instead defines its controller. (CR 901.8 separately gives Planechase's
  // planeswalking ability no source.) "Unknown" is game-facing text no rule
  // ever produced, invented by the display layer because the wire carried
  // nothing. The engine names those abilities now, so the invention has nothing
  // left to cover; if a name is ever missing again, an empty label is the honest
  // answer and the engine-side guard is what should fail.
  const triggerSourceName =
    entry.kind.type === "TriggeredAbility" ? entry.kind.data.source_name : undefined;
  const sourceName = details?.source_name || triggerSourceName || sourceObj?.name || "";
  const localized = useLocalizedCardContent(sourceName);
  const displaySourceName = localized?.name || sourceName;
  const imageProps = sourceObj ? objectImageProps(sourceObj) : null;
  const sourceIsToken = sourceObj?.display_source === "Token" || Boolean(details?.token_image_ref);
  const sourceTokenImageRef =
    sourceObj?.display_source === "Token" ? sourceObj.token_image_ref : details?.token_image_ref;
  const rowOwnerRef = details?.printed_ref ?? undefined;

  const { src, isLoading, rungs, advanceFailedSource, ownerFace } = useCardImage(
    imageProps?.cardName ?? sourceName,
    {
    size: "normal",
    faceIndex: imageProps?.faceIndex ?? 0,
    isToken: sourceIsToken,
    tokenFilters: imageProps?.tokenFilters,
    tokenImageRef: sourceTokenImageRef,
    oracleId: imageProps?.oracleId,
    faceName: imageProps?.faceName,
    // A present row owns both printing and identity; never borrow a stale live identity.
    ownerPrinting: details ? (rowOwnerRef ? details.printing : undefined) : imageProps?.ownerPrinting,
    ownerPrintedRef: rowOwnerRef,
    },
  );

  const isSpell = entry.kind.type === "Spell";
  const displayManaCost =
    isSpell && pendingCast?.object_id === entry.source_id
      ? pendingCast.cost
      : sourceObj?.mana_cost;
  const isTriggered = entry.kind.type === "TriggeredAbility";
  const animationSpeed = usePreferencesStore((s) => s.animationSpeedMultiplier);
  // CR 400.7 + CR 704.5d: the card identity an `AllCopies` yield matches on.
  // Prefer the engine-stamped `source_card_id` (set on triggered abilities so it
  // survives the source ceasing — a token that left the battlefield is gone from
  // `objects`), falling back to the live object for entries that carry no stamp.
  const yieldCardId =
    (entry.kind.type === "TriggeredAbility" ? entry.kind.data.ability.source_card_id : undefined) ??
    sourceObj?.card_id;
  // CR 117.3d: a stored yield the viewer already holds for this entry, so the
  // menu can surface a Revoke that echoes the exact engine-owned YieldTarget
  // (the frontend never constructs an incarnation or card_id itself).
  // The per-trigger `description` this entry carries — the G5 discriminator.
  const entryDescription =
    entry.kind.type === "TriggeredAbility" ? entry.kind.data.description ?? undefined : undefined;
  const matchingYield = priorityYields?.find((y) => {
    // Mirror the engine's None-wildcard rule (game_state.rs `is_priority_yielded`):
    // an absent/null `trigger_description` matches ANY entry description (coarse/
    // legacy yields), while a value matches only that exact trigger. A strict-only
    // compare would wrongly hide the Revoke pill for legacy yields still held.
    const stored = "ThisObject" in y.target ? y.target.ThisObject : y.target.AllCopies;
    const descMatches =
      stored.trigger_description == null || stored.trigger_description === entryDescription;
    return "ThisObject" in y.target
      ? y.target.ThisObject.source_id === entry.source_id && descMatches
      : yieldCardId !== undefined && y.target.AllCopies.card_id === yieldCardId && descMatches;
  });
  // Localize from the engine's typed `ability_kind`; with none (an older engine),
  // show the engine's `kind_label` verbatim. Never parse `kind_label`.
  // Ability descriptions below remain in their original text.
  const abilityLabel = details?.ability_kind
    ? formatStackAbilityKind(details.ability_kind, t)
    : details?.kind_label ?? (entry.kind.type === "ActivatedAbility"
    ? t("stack.activated")
    : isTriggered && triggerSourceName
      ? t("stack.triggeredFrom", { source: displaySourceName })
      : t("stack.triggered"));
  const triggerDescription = stackEntryDescription(entry, details, sourceName);
  const targetLabels = details?.targets?.map((target) => target.label) ?? [];
  const hiddenTargetCount = Math.max(0, targetLabels.length - 2);
  const selectedModeLabels = isSpell ? details?.selected_mode_labels ?? [] : [];
  // The chosen {X} is a resolved value (like a chosen color), not just a cost —
  // pull it out for a dedicated, always-visible badge and drop it from the
  // capped paid-chip row so it isn't shown twice.
  const xValueFact = details?.paid?.find((fact) => fact.type === "XValue");
  const xValue = xValueFact?.type === "XValue" ? xValueFact.data.value : undefined;
  const paidLabels =
    details?.paid?.filter((fact) => fact.type !== "XValue").map((fact) => formatPaidFact(fact, t)) ??
    [];
  const contextLabels = details?.trigger_context?.map((context) => context.label) ?? [];
  const stormCopyCount = details?.provenance?.type === "Storm"
    ? details.provenance.data.copy_count
    : undefined;
  const revealedLabel =
    revealedCards && revealedCards.length > 0
      ? t("stack.revealedCards", { cards: revealedCards.join(", ") })
      : undefined;
  // The engine computes the live controller (CR 112.2 + CR 613.1b); `??` is this
  // file's own established structural fallback for a prop the sole production
  // caller always supplies (`details?.source_name`, `details?.kind_label`,
  // `details?.targets` all use it above), not a semantic choice between two
  // engine fields.
  const liveController = details?.controller ?? entry.controller;
  const seatColor = useSeatColor(liveController);
  // Subscribe for lobby-name updates; the store helper owns display-name fallback.
  useMultiplayerStore((s) => s.playerNames);
  const controllerName = getPlayerDisplayName(liveController, playerId);

  // Targeting: whether the engine is currently asking THIS seat to choose an
  // object and this stack entry is one of the choices. `getWaitingForObjectChoiceIds`
  // is the single WaitingFor -> choosable-ObjectId authority the battlefield,
  // zones, and attachment dialogs already read; the stack reads it too, so every
  // variant whose engine-authored legal set can name a stack object lights up
  // here without a per-variant branch — CR 115.7 retargets (Bolt Bend onto a
  // counterspell), CR 707.10c "may choose new targets for the copy", and plain
  // CR 601.2c target announcement alike.
  const isValidTarget =
    canActForWaitingState && getWaitingForObjectChoiceIds(waitingFor).includes(choiceObjectId);

  // Ring style: targeting glow overrides default ring
  const ringClass = isValidTarget
    ? "ring-4 ring-cyan-300 shadow-[0_0_18px_5px_rgba(103,232,249,0.85)]"
    : "ring-1 ring-white/10";

  const accessibleEntryName =
    [displaySourceName, isSpell ? "" : abilityLabel].filter(Boolean).join(", ") || t("stack.title");
  const performEntryAction = () => {
    if (isValidTarget) {
      dispatchAction({ type: "ChooseTarget", data: { target: { Object: choiceObjectId } } });
    } else {
      inspectObject(entry.source_id);
    }
  };
  const handleClick = () => {
    if (longPressFired.current) { longPressFired.current = false; return; }
    if (lastPointerType.current === "touch" || lastPointerType.current === "pen") onTap?.();
    performEntryAction();
  };
  const handleKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== "Enter" && event.key !== " " && event.key !== "Spacebar") return;
    // Nested controls keep their native activation, not the card's action.
    event.stopPropagation();
    if (event.target !== event.currentTarget) return;
    event.preventDefault();
    performEntryAction();
  };
  const handleEntryFocus = (event: FocusEvent<HTMLDivElement>) => {
    // React also bubbles focus from body portals; only panel controls raise it.
    if (!event.currentTarget.contains(event.target)) return;
    onFocusChange?.(true);
    if (event.target === event.currentTarget) inspectObject(entry.source_id);
  };
  const handleEntryBlur = (event: FocusEvent<HTMLDivElement>) => {
    if (event.relatedTarget instanceof Node && event.currentTarget.contains(event.relatedTarget)) return;
    inspectObject(null);
    onFocusChange?.(false);
  };

  const targetsControlLabel = hiddenTargetCount > 0
    ? t("stack.moreTargets", { count: hiddenTargetCount })
    : t("stack.allTargets");
  // The chip is 32px of text room inside the 44px target, so it draws a short mark
  // ("+2", or an overflow dots glyph when nothing is hidden); the full label stays the accessible name.
  const targetsChipLabel = hiddenTargetCount > 0 ? `+${hiddenTargetCount}` : "\u22EF";
  const metadata = (stormCopyCount !== undefined || revealedLabel !== undefined || targetLabels.length > 0 || paidLabels.length > 0 || contextLabels.length > 0) && (
    <div
      className={`${isSpell ? "" : "mt-1 "}flex flex-wrap items-start gap-1`}
    >
      {stormCopyCount !== undefined && (
        <span
          className="max-w-full rounded bg-violet-950/90 px-1.5 py-0.5 text-[8px] font-semibold text-violet-100 shadow"
          title={t("storm.copies", { count: stormCopyCount })}
        >
          {t("storm.copies", { count: stormCopyCount })}
        </span>
      )}
      {revealedLabel !== undefined && (
        <span
          data-testid="stack-revealed-cards"
          className="max-w-full truncate rounded bg-emerald-950/90 px-1.5 py-0.5 text-[8px] font-semibold text-emerald-100 shadow"
          title={revealedLabel}
        >
          {revealedLabel}
        </span>
      )}
      {targetLabels.slice(0, 2).map((label, targetIndex) => (
        <span
          key={`target-${targetIndex}-${label}`}
          className="max-w-full truncate rounded bg-cyan-950/90 px-1.5 py-0.5 text-[8px] font-semibold text-cyan-100 shadow"
          title={t("stack.targetingLabel", { label })}
        >
          → {label}
        </span>
      ))}
      {paidLabels.slice(0, 2).map((label) => (
        <span
          key={`paid-${label}`}
          className="max-w-full rounded bg-amber-950/90 px-1.5 py-0.5 text-[8px] font-semibold text-amber-100 shadow"
          title={label}
        >
          {label}
        </span>
      ))}
      {targetLabels.length === 0 && contextLabels.length > 0 && (
        <TriggerContextLabel label={contextLabels[0]} />
      )}
    </div>
  );

  return (
    <motion.div
      layout
      initial={flightHidden ? false : { opacity: 0, x: 30, scale: 0.9 }}
      animate={{ opacity: 1, x: 0, scale: 1 }}
      exit={{ opacity: 0, x: 30, scale: 0.9 }}
      transition={
        // A triggered ability arrives a beat after the tag on its card.
        isTriggered
          ? triggerArrival(index, pacingMultiplier, animationSpeed)
          : {
              delay: index * 0.03 * pacingMultiplier,
              duration: pacingMultiplier === 0 ? 0 : undefined,
            }
      }
      style={flightHidden ? { ...style, visibility: "hidden" } : style}
      data-stack-entry={entry.id}
      data-object-id={entry.id}
      data-grouped-ids={groupedObjectIds && groupedObjectIds.length > 1 ? groupedObjectIds.join(" ") : undefined}
      data-card-hover
      role="group"
      tabIndex={0}
      aria-label={accessibleEntryName}
      className="relative cursor-pointer focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-cyan-300"
      onClick={handleClick}
      onKeyDown={handleKeyDown}
      onFocus={handleEntryFocus}
      onBlur={handleEntryBlur}
      onMouseEnter={isMobile ? undefined : () => {
        inspectObject(entry.source_id);
        onHoverChange?.(true);
      }}
      onMouseLeave={isMobile ? undefined : () => {
        inspectObject(null);
        onHoverChange?.(false);
      }}
      {...longPressHandlers}
      onPointerDown={(event) => {
        lastPointerType.current = event.pointerType;
        onLongPressPointerDown(event);
      }}
    >
      {/* Seat-color left-edge bar — identifies controller at a glance in multiplayer. */}
      <div
        className="pointer-events-none absolute inset-y-0 left-0 z-[1] w-[3px] rounded-l-lg"
        style={{ backgroundColor: seatColor }}
      />
      {/* Card image with explicit inline dimensions (Tailwind can't handle dynamic values) */}
      <div
        style={{ width: cardSize.width, height: cardSize.height }}
        className={`relative overflow-hidden rounded-lg shadow-lg ${ringClass}`}
      >
        {isLoading ? (
          <div
            className="animate-pulse rounded-lg bg-gray-700 border border-gray-600"
            style={{ width: cardSize.width, height: cardSize.height }}
          />
        ) : !src ? (
          // Issue #6156 on the stack: this path is explicitly token-aware
          // (`sourceIsToken` / `sourceTokenImageRef` above), so an artless
          // token's triggered or activated ability landed here and pulsed
          // forever — worse than a blank square, since it implies the art is
          // still coming. Name the source instead.
          <CardArtFallback
            name={displaySourceName}
            nameFontPx={stackNameTitleFontPx(cardSize.height)}
            className="h-full w-full rounded-lg border border-gray-600"
          />
        ) : (
          <CardFoilImage
            ownerFace={ownerFace}
            foilHidden={flightHidden}
            foilObjectId={entry.source_id ?? entry.id}
            src={src}
            {...getCardImageSrcSetProps(src, rungs)}
            alt={displaySourceName}
            className="h-full w-full object-cover"
            draggable={false}
            onError={() => advanceFailedSource?.(src)}
          />
        )}
      </div>
      {/* @container overlay sized to the card (sibling of the overflow-hidden
          image wrapper, so the pip backdrop isn't clipped at the card edge).
          absolute inset-0 takes its width from the relative outer wrapper, so
          container-type can't collapse it; pips scale in cqi with the stack
          card's width instead of a fixed px size. */}
      {isSpell && displayManaCost && (
        <div className="pointer-events-none absolute inset-0 @container">
          <ManaCostPips cost={displayManaCost} size="fluid" />
        </div>
      )}

      {/* Badge: unimplemented-mechanics warning (issue #4711). Hand and
          battlefield cards already surface this through CardImage; a spell is
          most consequential while it is on the stack about to resolve, so the
          same badge is shown here from the same engine-provided projection. */}
      <UnimplementedMechanicsBadge mechanics={sourceObj?.unimplemented_mechanics} variant="corner" />

      {/* Badge: ×N coalesce count for engine-grouped mass triggers. */}
      {groupCount > 1 && (
        <span className="absolute -left-1.5 -top-2 z-30 rounded-full bg-purple-600 px-2 py-0.5 text-[10px] font-bold leading-none text-white shadow-md">
          ×{groupCount}
        </span>
      )}

      {/* Chosen X sits on the name pill's row at the right edge: below the cost pips on the title line,
          under the Next badge, and clear of the pill (its width cap is 65% of the card). */}
      {xValue !== undefined && (
        <span
          data-testid="stack-x-badge"
          className="absolute -right-1.5 z-30 flex items-center rounded-full bg-purple-600 px-1.5 font-bold text-white shadow-md"
          style={{
            top: stackNameTagTopPx(cardSize.height),
            height: stackNameTagPillHeightPx(cardSize.height),
            fontSize: stackNameTagFontPx(cardSize.height),
          }}
          title={t("stack.paidXValue", { value: xValue })}
        >
          X={xValue}
        </span>
      )}

      {/* Badge: "Casting..." for pending spells, "Next" for top of stack */}
      {isPending ? (
        <span className="absolute -right-1 -top-2 animate-pulse rounded-full bg-cyan-500 px-2 py-0.5 text-[10px] font-bold text-black shadow-md">
          {t("stack.casting")}
        </span>
      ) : isTop && (
        <span className="absolute -right-1 -top-2 rounded-full bg-amber-500 px-2 py-0.5 text-[10px] font-bold text-black shadow-md">
          {t("stack.next")}
        </span>
      )}

      {/* Ability badge overlay (non-spell entries: triggered/activated) */}
      {!isSpell && (
        <div
          className="absolute inset-x-0 bottom-0 z-10 overflow-y-auto rounded-b-lg border-t border-white/10 bg-gray-900/95 px-1.5 py-1 backdrop-blur-sm"
          style={{ top: stackFanStepPx(cardSize.height, followsAbility) }}
          title={stackEntryTitle(abilityLabel, triggerDescription, targetLabels, paidLabels, contextLabels, t)}
        >
          <RichLabel
            text={abilityLabel}
            size="xs"
            className="block truncate text-[11px] font-semibold text-purple-300"
          />
          {triggerDescription && (
            <RichLabel
              text={triggerDescription}
              size="xs"
              className="mt-0.5 block break-words text-[10px] leading-tight text-gray-300"
            />
          )}
          {metadata}
        </div>
      )}

      {!isSpell && localized?.oracle_text && (
        <PopoverMenu
          ariaLabel={t("stack.readAbility")}
          variant="dialog"
          menuWidthPx={360}
          onOpenChange={(open) => {
            if (open) {
              inspectObject(null);
              setPreviewSticky(false);
              onHoverChange?.(false);
            }
          }}
          renderTrigger={({ ref, open, toggle }) => (
            // The reserved side rail keeps all three controls off the text.
            <button
              ref={ref}
              type="button"
              data-testid="stack-read-ability"
              aria-label={t("stack.readAbility")}
              aria-haspopup="dialog"
              aria-expanded={open}
              title={t("stack.readAbility")}
              onPointerDown={(event) => event.stopPropagation()}
              onClick={toggle}
              className="absolute top-1 z-30 flex h-11 w-11 items-center justify-center rounded-full bg-slate-800/90 text-slate-100 shadow-md ring-1 ring-white/25 hover:bg-slate-700"
              style={{ left: cardSize.width + 4 }}
            >
              <svg viewBox="0 0 20 20" fill="none" stroke="currentColor" aria-hidden="true" className="h-4 w-4">
                <path d="M3 3h5l2 2 2-2h5v13h-5l-2 2-2-2H3V3Zm7 2v13" />
              </svg>
            </button>
          )}
        >
          {(close) => (
            <div className="p-3">
              <h2 className="font-semibold text-white">{displaySourceName}</h2>
              <p className="mt-1 text-xs text-purple-300">{abilityLabel}</p>
              {triggerDescription && (
                <div className="mt-3">
                  <h3 className="text-xs text-slate-400">{t("cardTextReference.originalAbility")}</h3>
                  <RichLabel text={triggerDescription} size="xs" className="mt-1 block whitespace-pre-wrap text-sm text-slate-200" />
                </div>
              )}
              <CardTextReference text={localized.oracle_text} />
              <button type="button" onClick={close} className="mt-3 min-h-11 rounded-lg border border-white/20 px-3 text-sm text-white">
                {t("common:actions.close")}
              </button>
            </div>
          )}
        </PopoverMenu>
      )}

      {isSpell && (
        // One scrolling flow keeps every metadata row above the modes, even at
        // the compact floor. The gutter leaves the target button off all text.
        <div
          data-testid="stack-spell-details"
          className={`absolute bottom-0 left-1 right-1 isolate overflow-y-auto ${targetLabels.length > 0 ? "pl-12" : ""}`}
          style={{ top: stackFanStepPx(cardSize.height, followsAbility) }}
        >
          {metadata}
          {selectedModeLabels.length > 0 && (
            <section
              aria-label={t("stack.selectedModes")}
              className="mt-1 rounded-b-lg border-t border-white/10 bg-gray-900/95 px-1.5 py-1 backdrop-blur-sm"
            >
              <span className="block break-words text-[10px] font-semibold uppercase tracking-wide text-purple-300">
                {t("stack.selectedModes")}
              </span>
              <ul className="mt-0.5 list-inside list-disc break-words text-[10px] leading-tight text-gray-300">
                {selectedModeLabels.map((label, index) => (
                  <li key={`${index}-${label}`}>{renderDescription(label, sourceName)}</li>
                ))}
              </ul>
            </section>
          )}
        </div>
      )}

      {targetLabels.length > 0 && (
        <PopoverMenu
          ariaLabel={t("stack.allTargets")}
          variant="dialog"
          menuWidthPx={240}
          renderTrigger={({ ref, open, toggle }) => (
            <button
              ref={ref}
              type="button"
              aria-haspopup="dialog"
              aria-expanded={open}
              aria-label={targetsControlLabel}
              title={t("stack.titleTargets", { targets: targetLabels.join(", ") })}
              onPointerDown={(event) => event.stopPropagation()}
              onClick={toggle}
              className={`group absolute z-30 flex h-11 w-11 items-center justify-center bg-transparent p-0 outline-none ${isSpell ? "bottom-1 left-1" : ""}`}
              style={isSpell ? undefined : { left: cardSize.width + 4, top: 4 + STACK_ABILITY_RAIL_WIDTH_PX }}
            >
              <span data-testid="stack-targets-chip" className="min-h-5 max-w-full whitespace-nowrap rounded bg-cyan-800/95 px-1.5 text-[10px] font-semibold leading-5 text-cyan-50 shadow ring-1 ring-cyan-400/60 group-hover:bg-cyan-700 group-focus-visible:outline group-focus-visible:outline-2 group-focus-visible:outline-offset-1 group-focus-visible:outline-white">{targetsChipLabel}</span>
            </button>
          )}
        >
          {(close) => (
            <div className="p-3">
              <h2 className="text-xs font-semibold uppercase tracking-wide text-cyan-200">{t("stack.allTargets")}</h2>
              <ul className="mt-1.5 space-y-1">
                {targetLabels.map((label, targetIndex) => (
                  <li key={`${targetIndex}-${label}`} className="break-words text-sm text-slate-100">
                    → {label}
                  </li>
                ))}
              </ul>
              <button type="button" onClick={close} className="mt-3 min-h-11 rounded-lg border border-white/20 px-3 text-sm text-white">
                {t("common:actions.close")}
              </button>
            </div>
          )}
        </PopoverMenu>
      )}

      {/* CR 117.3d: discoverable auto-pass (yield) control on triggered abilities.
          A fixed-size icon-button (amber when a yield stands) is the trigger;
          its accessible label and title describe the state. The menu uses
          PopoverMenu — portaled to <body>, so it escapes the stack panel's
          clipping/transform context, paints above the target-arc overlay, and
          dismisses on outside-click/Escape (the bespoke in-card menu did none of
          these). Each option dispatches SetPriorityYield; the frontend only names
          the source + scope (Add) or echoes a stored YieldTarget (Remove). */}
      {isTriggered && (
        <PopoverMenu
          ariaLabel={matchingYield ? t("priorityYield.menuButtonActive") : t("priorityYield.menuButton")}
          ownsActivationKeys
          menuWidthPx={248}
          onOpenChange={(menuOpen) => {
            // Drop any hover/sticky card preview when the menu opens so it isn't
            // left lingering on screen while the player reads the options.
            if (menuOpen) {
              inspectObject(null);
              setPreviewSticky(false);
              onHoverChange?.(false);
            }
          }}
          renderTrigger={({ ref, open, toggle }) => {
            // A standing yield keeps the same independent side-rail slot.
            const active = matchingYield != null;
            return (
              <button
                ref={ref}
                type="button"
                aria-haspopup="menu"
                aria-expanded={open}
                aria-label={active ? t("priorityYield.menuButtonActive") : t("priorityYield.menuButton")}
                aria-pressed={active}
                title={active ? t("priorityYield.menuButtonActive") : t("priorityYield.menuButton")}
                onPointerDown={(e) => e.stopPropagation()}
                onClick={toggle}
                style={{ left: cardSize.width + 4, top: 4 + 2 * STACK_ABILITY_RAIL_WIDTH_PX }}
                className={`absolute z-30 flex h-11 w-11 items-center justify-center rounded-full p-2 shadow-md ring-1 backdrop-blur-sm transition-colors ${
                  active
                    ? "bg-amber-500/95 text-black ring-amber-300"
                    : open
                      ? "bg-black/70 text-white ring-white/40"
                      : "bg-black/45 text-white/85 ring-white/25 hover:bg-black/70 hover:text-white hover:ring-white/40"
                }`}
              >
                <YieldMuteIcon muted={active} />
                <span className="sr-only">
                  {active ? t("priorityYield.menuButtonShortActive") : t("priorityYield.menuButtonShort")}
                </span>
              </button>
            );
          }}
        >
          {(close) => (
            <>
              {/* Explanatory header — the "full context" of what this control does,
                  so the scope options below read as a refinement, not a mystery. */}
              <div className="px-3 pb-2 pt-1.5">
                <div className="flex items-center gap-1.5 text-sm font-bold text-white">
                  <YieldMuteIcon muted={false} />
                  {t("priorityYield.menuHeader")}
                </div>
                <p className="mt-1 text-xs font-normal leading-snug text-gray-400">
                  {t("priorityYield.menuExplainer")}
                </p>
              </div>
              <div className="mx-2 mb-1 border-t border-white/10" />
              <button
                role="menuitem"
                type="button"
                className="flex w-full flex-col items-start gap-0.5 px-3 py-2 text-left transition-colors hover:bg-white/10"
                onClick={() => {
                  dispatchAction({
                    type: "SetPriorityYield",
                    data: { op: { type: "Add", data: { source_id: entry.source_id, scope: "ThisObject" } } },
                  });
                  close();
                }}
              >
                <span className="text-sm font-semibold text-purple-200">{t("priorityYield.yieldThis")}</span>
                <span className="text-xs font-normal leading-tight text-gray-400">
                  {t("priorityYield.yieldThisHint", { source: displaySourceName })}
                </span>
              </button>
              <button
                role="menuitem"
                type="button"
                className="flex w-full flex-col items-start gap-0.5 px-3 py-2 text-left transition-colors hover:bg-white/10"
                onClick={() => {
                  dispatchAction({
                    type: "SetPriorityYield",
                    data: { op: { type: "Add", data: { source_id: entry.source_id, scope: "AllCopies" } } },
                  });
                  close();
                }}
              >
                <span className="text-sm font-semibold text-purple-200">{t("priorityYield.yieldAllCopies")}</span>
                <span className="text-xs font-normal leading-tight text-gray-400">
                  {t("priorityYield.allCopiesHint", { source: displaySourceName })}
                </span>
              </button>
              {matchingYield && (
                <button
                  role="menuitem"
                  type="button"
                  className="flex w-full flex-col items-start gap-0.5 px-3 py-2 text-left transition-colors hover:bg-white/10"
                  onClick={() => {
                    dispatchAction({
                      type: "SetPriorityYield",
                      data: { op: { type: "Remove", data: { target: matchingYield.target } } },
                    });
                    close();
                  }}
                >
                  <span className="text-sm font-semibold text-amber-200">{t("priorityYield.revoke")}</span>
                  <span className="text-xs font-normal leading-tight text-gray-400">
                    {t("priorityYield.revokeHint")}
                  </span>
                </button>
              )}
            </>
          )}
        </PopoverMenu>
      )}

      {/* The button is a transparent 44px-or-taller touch/keyboard target that ends
          a gutter above the fan step; the visible tag is the flat pill inside it. Player names
          remain engine/lobby data. */}
      <button
        type="button"
        data-testid="stack-controller-name"
        aria-label={controllerName}
        title={controllerName}
        onPointerDown={(event) => event.stopPropagation()}
        onClick={(event) => {
          event.stopPropagation();
          // Touch browsers do not consistently focus buttons on tap. Keep the
          // tooltip's card raised until focus leaves this entry.
          event.currentTarget.focus();
          setShowControllerName((shown) => !shown);
        }}
        onBlur={() => setShowControllerName(false)}
        className="group absolute left-[7px] z-20 flex items-start bg-transparent p-0 outline-none"
        style={{
          top: stackNameTagHitTopPx(cardSize.height, isSpell, followsAbility),
          height: stackNameTagHitHeightPx(cardSize.height),
          minWidth: stackNameTagHitHeightPx(cardSize.height),
          maxWidth: `min(${stackNameTagMaxWidthPx(cardSize.height)}px, 65%)`,
          paddingTop: stackNameTagTopPx(cardSize.height) - stackNameTagHitTopPx(cardSize.height, isSpell, followsAbility),
        }}
      >
        <span
          data-testid="stack-controller-name-pill"
          className="block max-w-full truncate rounded-full text-center font-bold text-black shadow group-focus-visible:outline group-focus-visible:outline-2 group-focus-visible:outline-offset-1 group-focus-visible:outline-white"
          style={{
            height: stackNameTagPillHeightPx(cardSize.height),
            minWidth: stackNameTagPillHeightPx(cardSize.height),
            paddingInline: stackNameTagPadXPx(cardSize.height),
            fontSize: stackNameTagFontPx(cardSize.height),
            lineHeight: `${stackNameTagPillHeightPx(cardSize.height)}px`,
            backgroundColor: seatColor,
          }}
        >
          {controllerName}
        </span>
      </button>
      {showControllerName && (
        <span role="tooltip" className="pointer-events-none absolute bottom-2 left-2 z-40 max-w-[calc(100%-8px)] break-words rounded-md bg-slate-950/95 px-2 py-1 text-[10px] font-semibold text-white shadow-lg ring-1 ring-white/20">
          {controllerName}
        </span>
      )}
    </motion.div>
  );
}

// Bell (will stop for this trigger) vs. bell-off (auto-passing / muted). An SVG
// glyph is theme-aware via `currentColor` and crisp at badge size, unlike an
// emoji whose rendering varies by platform. Paths adapted from Lucide (MIT).
function formatPaidFact(fact: StackPaidFactView, t: TFunction<"game">): string {
  switch (fact.type) {
    case "XValue":
      return t("stack.paidXValue", { value: fact.data.value });
    case "ManaSpent":
      return t("stack.paidManaSpent", { amount: fact.data.amount });
    case "ColorsSpent":
      return t("stack.paidColorsSpent", { count: fact.data.distinct });
    case "Kicked":
      return fact.data.count > 1 ? t("stack.paidKickedTimes", { count: fact.data.count }) : t("stack.paidKicked");
    case "AdditionalCostPaid":
      return t("stack.paidAdditionalCost");
    case "CastVariant":
      return fact.data.variant;
    case "Convoked":
      return t("stack.paidConvoked", { count: fact.data.count });
    default:
      return "";
  }
}

function stackEntryTitle(
  label: string,
  description: string | undefined,
  targets: string[],
  paid: string[],
  context: string[],
  t: TFunction<"game">,
): string {
  return [
    description ? `${label}: ${description}` : label,
    targets.length > 0 ? t("stack.titleTargets", { targets: targets.join(", ") }) : "",
    paid.length > 0 ? t("stack.titlePaid", { paid: paid.join(", ") }) : "",
    context.length > 0 ? t("stack.titleContext", { items: context.join(", ") }) : "",
  ].filter(Boolean).join("\n");
}
