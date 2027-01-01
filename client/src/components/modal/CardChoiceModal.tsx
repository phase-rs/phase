import { useCallback, useEffect, useMemo, useState } from "react";
import type { CSSProperties } from "react";
import { motion } from "framer-motion";
import { useTranslation } from "react-i18next";
import type { ParseKeys, TFunction } from "i18next";

import { PriorZoneChoices } from "./PriorZoneChoices.tsx";
import { CardImage } from "../card/CardImage.tsx";
import { TriggerContextLabel } from "../stack/TriggerContextLabel.tsx";
import { formatStackAbilityKind } from "../../utils/formatStackAbilityKind.ts";
import { objectImageProps } from "../../services/cardImageLookup.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useGameDispatch } from "../../hooks/useGameDispatch.ts";
import { useTriggerContext } from "../../hooks/useTriggerContext.ts";
import { useInspectHoverProps } from "../../hooks/useInspectHoverProps.ts";
import { useIsCompactHeight } from "../../hooks/useIsCompactHeight.ts";
import { useSelectionPreview } from "../../hooks/useSelectionPreview.ts";
import type {
  ChoiceSourceView,
  CounterType,
  ExileCostSourceZone,
  LibraryPosition,
  ManaType,
  ObjectId,
  OutsideGameChoiceEntry,
  OutsideGameSelection,
  SerializedPlayerIdKey,
  TargetFilter,
  WaitingFor,
  Zone,
} from "../../adapter/types.ts";
import type {
  InteractionId,
  ViewerInteraction,
} from "../../adapter/generated/interaction/index.ts";
import { useCanActForWaitingState } from "../../hooks/usePlayerId.ts";
import {
  CancelButton,
  ChoiceCards,
  ChoiceHeaderConfirm,
  ChoiceOverlay,
  ConfirmButton,
  ScrollableCardStrip,
} from "./ChoiceOverlay.tsx";
import { ManaSymbol } from "../mana/ManaSymbol.tsx";
import { menuButtonClass } from "../menu/buttonStyles.ts";
import { formatCounterType } from "../../viewmodel/cardProps.ts";
import { getBoardChoiceView } from "../../viewmodel/gameStateView.ts";
import { BoosterPackModal, boosterPackEntries } from "./BoosterPackModal.tsx";
import { NamedChoiceModal, SecretAgendaModal } from "./NamedChoiceModal.tsx";
import { AuctionBidModal } from "./AuctionBidModal.tsx";
import { VoteChoiceModal } from "./VoteChoiceModal.tsx";
import { SpecializeColorModal } from "./SpecializeColorModal.tsx";
import { RoomDoorChoiceModal } from "./RoomDoorChoiceModal.tsx";
import {
  SeparatePilesChoiceModal,
  SeparatePilesPartitionModal,
} from "./SeparatePilesModal.tsx";
import { DungeonChoiceModal, RoomChoiceModal } from "./DungeonChoiceModal.tsx";
import {
  BlockerDamageAssignmentModal,
  DamageAssignmentModal,
} from "../combat/DamageAssignmentModal.tsx";
import { DistributeAmongModal } from "./DistributeAmongModal.tsx";
import { MoveCountersDistributionModal } from "./MoveCountersDistributionModal.tsx";
import { RemoveCountersModal } from "./RemoveCountersModal.tsx";
import { RetargetChoiceModal } from "./RetargetChoiceModal.tsx";
import { ProliferateModal } from "./ProliferateModal.tsx";
import { CategoryChoiceModal } from "./CategoryChoiceModal.tsx";
import { EachPlayerCopyChosenModal } from "./EachPlayerCopyChosenModal.tsx";
import {
  CoinFlipKeepModal,
  DieKeepModal,
  DigModal,
  DigRestSplitModal,
  RevealModal,
  RippleBottomOrderModal,
  RevealUntilBottomOrderModal,
  ScryModal,
  ArrangePlanarDeckTopModal,
  LibraryTopArrangementModal,
  SurveilModal,
} from "./cardChoice/libraryModals.tsx";
import {
  CHOICE_CARD_IMAGE_CLASS,
  CostActionFooter,
  EFFECT_ZONE_ACTION_LABEL_KEYS,
  EFFECT_ZONE_BADGE_KEYS,
  EFFECT_ZONE_VISUAL_CLASSES,
  canAssignDistinctCardTypes,
  searchChoiceAllowsPartialFind,
  searchChoiceSubtitle,
  type EffectZoneMode,
} from "./cardChoice/shared.tsx";
import { useManaValues } from "./cardChoice/useManaValues.ts";
import SelectableCardGrid from "./cardChoice/SelectableCardGrid.tsx";
import { PlacementOrderStrip } from "./reorder/PlacementOrderStrip";
import { isReorderOf } from "./reorder/useReorderList";
import { CardOrganizerToolbar } from "./cardChoice/CardOrganizerToolbar.tsx";
import { useCardOrganizer } from "./cardChoice/useCardOrganizer.ts";
type SearchChoice = Extract<WaitingFor, { type: "SearchChoice" }>;
type SearchPartitionChoice = Extract<
  WaitingFor,
  { type: "SearchPartitionChoice" }
>;
type OutsideGameChoice = Extract<WaitingFor, { type: "OutsideGameChoice" }>;
type ChooseFromZoneChoice = Extract<
  WaitingFor,
  { type: "ChooseFromZoneChoice" }
>;
type EffectZoneChoice = Extract<WaitingFor, { type: "EffectZoneChoice" }>;
type DrawnThisTurnTopdeckChoice = Extract<
  WaitingFor,
  { type: "DrawnThisTurnTopdeckChoice" }
>;
type PayCost = Extract<WaitingFor, { type: "PayCost" }>;
type MultiTargetSelection = Extract<
  WaitingFor,
  { type: "MultiTargetSelection" }
>;
type PayManaAbilityMana = Extract<WaitingFor, { type: "PayManaAbilityMana" }>;
type CollectEvidenceChoice = Extract<
  WaitingFor,
  { type: "CollectEvidenceChoice" }
>;
type PairChoice = Extract<WaitingFor, { type: "PairChoice" }>;
type ChooseLegend = Extract<WaitingFor, { type: "ChooseLegend" }>;
type CommanderZoneChoice = Extract<WaitingFor, { type: "CommanderZoneChoice" }>;
type RevealUntilKeptChoice = Extract<
  WaitingFor,
  { type: "RevealUntilKeptChoice" }
>;
type RepeatDecision = Extract<WaitingFor, { type: "RepeatDecision" }>;
type ManifestDreadChoice = Extract<WaitingFor, { type: "ManifestDreadChoice" }>;
type DamageSourceChoice = Extract<WaitingFor, { type: "DamageSourceChoice" }>;
type LearnChoice = Extract<WaitingFor, { type: "LearnChoice" }>;
type BeholdChoice = Extract<WaitingFor, { type: "BeholdChoice" }>;
type EmpowerJaceChoice = Extract<WaitingFor, { type: "EmpowerJaceChoice" }>;
type MemberOrderChoice = Extract<WaitingFor, { type: "MemberOrderChoice" }>;

function useAllowsCancelCast(): boolean | undefined {
  return useGameStore((s) => s.gameState?.allows_cancel_cast);
}

function selectionInteractionId(
  interaction: ViewerInteraction | null,
  specType: "select" | "groupedSequence" = "select",
): InteractionId | null {
  for (const opportunity of interaction?.opportunities ?? []) {
    if (opportunity.response.type !== "schema") continue;
    if (opportunity.response.data.spec.type === specType) {
      return opportunity.interactionId;
    }
  }
  return null;
}

function effectZoneChoiceFallbackKey(data: EffectZoneChoice["data"]): string {
  return [
    data.player,
    data.source_id,
    data.cards.join(","),
    data.count,
    data.min_count ?? 0,
    data.up_to === true,
    data.effect_kind,
    data.zone,
    data.destination ?? "",
  ].join("|");
}

function payCostPromptKey(data: PayCost["data"]): string {
  return [
    data.player,
    JSON.stringify(data.kind),
    data.choices.join(","),
    data.count,
    data.min_count,
    JSON.stringify(data.resume),
  ].join("|");
}

/**
 * Generic card choice modal for Scry, Dig, Surveil, Reveal, Search, and NamedChoice.
 * Renders based on the WaitingFor type.
 */
export function CardChoiceModal() {
  const { t } = useTranslation("game");
  const canActForWaitingState = useCanActForWaitingState();
  const waitingFor = useGameStore((s) => s.waitingFor);
  const objects = useGameStore((s) => s.gameState?.objects);
  const activeSelectInteractionId = useGameStore((s) =>
    selectionInteractionId(s.viewerInteraction),
  );
  const activeGroupedInteractionId = useGameStore((s) =>
    selectionInteractionId(s.viewerInteraction, "groupedSequence"),
  );
  const source = useGameStore((s) => s.gameState?.derived?.choice_source);
  const scryPromptId = useGameStore((s) => s.gameState?.derived?.scry_prompt_id);
  const promptIdentity = useGameStore((s) => s.gameState?.derived?.waiting_for_identity);

  if (!waitingFor) return null;

  switch (waitingFor.type) {
    case "LibraryTopArrangement":
      if (!canActForWaitingState) return null;
      return (
        <LibraryTopArrangementModal
          key={JSON.stringify(waitingFor.data)}
          data={waitingFor.data}
        />
      );
    case "ScryChoice":
      if (!canActForWaitingState) return null;
      return (
        <ScryModal
          key={
            activeSelectInteractionId ??
            scryPromptId ??
            `${waitingFor.data.player}:${waitingFor.data.cards.join(",")}`
          }
          data={waitingFor.data}
        />
      );
    case "ArrangePlanarDeckTopChoice":
      if (!canActForWaitingState) return null;
      return <ArrangePlanarDeckTopModal data={waitingFor.data} />;
    case "RippleBottomOrder":
      if (!canActForWaitingState) return null;
      return (
        <RippleBottomOrderModal
          key={waitingFor.data.cards.join("-")}
          data={waitingFor.data}
        />
      );
    case "RevealUntilBottomOrder":
      if (!canActForWaitingState) return null;
      return (
        <RevealUntilBottomOrderModal
          key={
            activeSelectInteractionId ??
            `${waitingFor.data.player}:${waitingFor.data.source_id}:${waitingFor.data.cards.join(",")}`
          }
          data={waitingFor.data}
        />
      );
    case "DigBottomOrder":
      if (!canActForWaitingState) return null;
      return (
        <RevealUntilBottomOrderModal
          key={
            activeSelectInteractionId ??
            `${waitingFor.data.player}:${waitingFor.data.source_id}:${waitingFor.data.cards.join(",")}`
          }
          data={waitingFor.data}
        />
      );
    case "CoinFlipKeepChoice":
      if (!canActForWaitingState) return null;
      // The modal seeds its picks from `data` at mount, and two prompts in a row can
      // offer the same coins, so the key names this occurrence. `promptIdentity` is a
      // digest of the prompt's contents and cannot tell the two apart.
      return (
        <CoinFlipKeepModal
          key={activeGroupedInteractionId ?? promptIdentity ?? JSON.stringify(waitingFor.data)}
          data={waitingFor.data}
        />
      );
    case "DieKeepChoice":
      if (!canActForWaitingState) return null;
      return <DieKeepModal data={waitingFor.data} />;
    case "DigChoice":
      if (!canActForWaitingState) return null;
      // Prompt-identity key, same as `DigRestSplitChoice` below: the modal
      // seeds its selection from `data` at mount, so two consecutive dig
      // prompts (a double-keep dig's first and second selection) must
      // REMOUNT it rather than re-render with the first prompt's stale ids
      // still selected. Destination + count join the card list so prompts
      // over overlapping piles still differ.
      return (
        <DigModal
          key={`${waitingFor.data.player}:${waitingFor.data.source_id}:${waitingFor.data.kept_destination}:${waitingFor.data.keep_count}:${waitingFor.data.cards.join(",")}`}
          data={waitingFor.data}
        />
      );
    case "DigRestSplitChoice":
      if (!canActForWaitingState) return null;
      // Prompt-identity key, same as `RippleBottomOrder` above: the modal
      // seeds its drag order from `data.cards` at mount, so two consecutive
      // split prompts must REMOUNT it rather than re-render it with the first
      // prompt's stale ids still selected.
      return (
        <DigRestSplitModal
          key={waitingFor.data.cards.join("-")}
          data={waitingFor.data}
        />
      );
    case "SurveilChoice":
      if (!canActForWaitingState) return null;
      return <SurveilModal data={waitingFor.data} />;
    case "RevealChoice":
      if (!canActForWaitingState) return null;
      return <RevealModal data={waitingFor.data} />;
    case "SearchChoice":
      if (!canActForWaitingState) return null;
      return <SearchModal data={waitingFor.data} />;
    case "SearchPartitionChoice":
      if (!canActForWaitingState) return null;
      return <SearchPartitionModal data={waitingFor.data} />;
    case "OutsideGameChoice": {
      if (!canActForWaitingState) return null;
      // CR 400.11b: an opened booster pack is an outside-the-game choice whose
      // candidates are all revealed cards from one pack — shown as the pack
      // itself rather than as the wishboard's name list.
      const pack = boosterPackEntries(waitingFor.data.choices);
      if (pack) {
        return (
          <BoosterPackModal
            key={outsideGameChoiceKey(waitingFor.data)}
            data={waitingFor.data}
            entries={pack}
          />
        );
      }
      return (
        <OutsideGameModal
          key={outsideGameChoiceKey(waitingFor.data)}
          data={waitingFor.data}
        />
      );
    }
    case "ChooseFromZoneChoice":
      if (!canActForWaitingState) return null;
      // A "for each player, choose ..." iteration (Breach the Multiverse) emits
      // this WaitingFor once per player's zone in sequence. Keying on the prompt
      // identity (player + source + card set) remounts the modal between steps so
      // its internal `selectedSet` resets — otherwise a stale prior pick survives
      // and the next confirm dispatches a card not in the new candidate set.
      return (
        <ChooseFromZoneModal
          key={`${waitingFor.data.player}:${waitingFor.data.source_id}:${waitingFor.data.cards.join(",")}`}
          data={waitingFor.data}
        />
      );
    case "BeholdChoice":
      if (!canActForWaitingState) return null;
      return <BeholdChoiceModal data={waitingFor.data} />;
    case "EmpowerJaceChoice":
      if (!canActForWaitingState) return null;
      return <EmpowerJaceChoiceModal data={waitingFor.data} />;
    case "MemberOrderChoice":
      if (!canActForWaitingState) return null;
      return <MemberOrderChoiceModal data={waitingFor.data} />;
    case "EffectZoneChoice":
      if (!canActForWaitingState) return null;
      if (getBoardChoiceView(waitingFor, objects)) return null;
      return (
        <EffectZoneModal
          key={activeSelectInteractionId ?? effectZoneChoiceFallbackKey(waitingFor.data)}
          data={waitingFor.data}
        />
      );
    case "DrawnThisTurnTopdeckChoice":
      if (!canActForWaitingState) return null;
      return <DrawnThisTurnTopdeckModal data={waitingFor.data} />;
    case "NamedChoice":
      if (!canActForWaitingState) return null;
      return <NamedChoiceModal data={waitingFor.data} />;
    case "SecretAgendaChoice":
      if (!canActForWaitingState) return null;
      return <SecretAgendaModal key={waitingFor.data.object_id} data={waitingFor.data} />;
    case "OpponentGuess":
      // CR 608.2d: the guesser picks one of the offered options. Display-only —
      // reuses the generic option picker; the engine computes correctness.
      if (!canActForWaitingState) return null;
      return <NamedChoiceModal data={waitingFor.data} />;
    // Pre-choice behold ("choose a creature type and behold N of that type"):
    // same creature-type picker + ChooseOption dispatch as NamedChoice.
    case "CostTypeChoice":
      if (!canActForWaitingState) return null;
      return <NamedChoiceModal data={waitingFor.data} />;
    case "DamageSourceChoice":
      if (!canActForWaitingState) return null;
      return <DamageSourceModal data={waitingFor.data} />;
    case "AuctionBid":
      if (!canActForWaitingState) return null;
      return (
        <AuctionBidModal
          key={promptIdentity ?? JSON.stringify(waitingFor.data)}
          data={waitingFor.data}
        />
      );
    case "VoteChoice":
      if (!canActForWaitingState) return null;
      return <VoteChoiceModal data={waitingFor.data} />;
    case "SeparatePilesPartition":
      if (!canActForWaitingState) return null;
      return <SeparatePilesPartitionModal data={waitingFor.data} />;
    case "SeparatePilesChoice":
      if (!canActForWaitingState) return null;
      return <SeparatePilesChoiceModal data={waitingFor.data} />;
    case "DiscardToHandSize":
      if (!canActForWaitingState) return null;
      return <DiscardModal key={waitingFor.data.cards.join(",")} data={waitingFor.data} />;
    case "ChooseUntapSubset":
      return null;
    case "PayCost": {
      if (!canActForWaitingState) return null;
      if (getBoardChoiceView(waitingFor, objects)) return null;
      const promptKey = promptIdentity ?? payCostPromptKey(waitingFor.data);
      return <PayCostDispatch key={promptKey} promptKey={promptKey} data={waitingFor.data} />;
    }
    case "MultiTargetSelection":
      if (!canActForWaitingState) return null;
      return <MultiTargetSelectionModal data={waitingFor.data} />;
    case "CastOffer":
      if (!canActForWaitingState) return null;
      if (waitingFor.data.kind.type === "Paradigm") {
        return <ParadigmCastOfferModal offers={waitingFor.data.kind.offers} />;
      }
      return null;
    case "PayManaAbilityMana":
      if (!canActForWaitingState) return null;
      return <PayManaAbilityManaModal data={waitingFor.data} />;
    case "CopyRetarget":
      // Handled by TargetingOverlay + battlefield clicks (ChooseTarget slot-by-slot).
      return null;
    case "BlightChoice":
    case "UnlessBlightChoice":
    case "CrewVehicle":
    case "StationTarget":
    case "SaddleMount":
      return null;
    case "CollectEvidenceChoice":
      if (!canActForWaitingState) return null;
      return <CollectEvidenceModal data={waitingFor.data} />;
    case "HarmonizeTapChoice":
      return null;
    case "PairChoice":
      if (!canActForWaitingState) return null;
      return <PairChoiceModal data={waitingFor.data} />;
    case "ChooseLegend":
      if (!canActForWaitingState) return null;
      return <LegendChoiceModal data={waitingFor.data} />;
    case "CommanderZoneChoice":
      if (!canActForWaitingState) return null;
      return <CommanderZoneChoiceModal data={waitingFor.data} />;
    case "RevealUntilKeptChoice":
      if (!canActForWaitingState) return null;
      return <RevealUntilKeptChoiceModal data={waitingFor.data} />;
    case "RepeatDecision":
      if (!canActForWaitingState) return null;
      return <RepeatDecisionModal data={waitingFor.data} />;
    case "ConniveDiscard":
      if (!canActForWaitingState) return null;
      return (
        <DiscardModal
          key={waitingFor.data.cards.join(",")}
          data={waitingFor.data}
          title={t("cardChoice.discard.titleConnive", {
            count: waitingFor.data.count,
          })}
          reason={t("cardChoice.discard.reason.connive")}
        />
      );
    case "DiscardChoice":
      if (!canActForWaitingState) return null;
      return (
        <DiscardModal
          source={source}
          key={waitingFor.data.cards.join(",")}
          data={waitingFor.data}
          title={
            waitingFor.data.up_to && (waitingFor.data.min_count ?? 0) > 0
              ? t("cardChoice.discard.titleMin", {
                  count: waitingFor.data.min_count,
                })
              : waitingFor.data.up_to
                ? t("cardChoice.discard.titleUpTo", {
                    count: waitingFor.data.count,
                  })
                : t("cardChoice.discard.titleExact", {
                    count: waitingFor.data.count,
                  })
          }
        />
      );
    case "HeroEventChoice": {
      if (!canActForWaitingState) return null;
      // Per-prompt key: Baxter copies re-prompt the same hero with the same
      // offer, and queue steps advance the same Event — `copies_pending` plus
      // the recorded-answer count disambiguate what `cards` alone cannot, so a
      // stale selection never survives into the next prompt.
      const heroEventKey = `${waitingFor.data.event_id}:${waitingFor.data.player}:${waitingFor.data.copies_pending}:${waitingFor.data.answers?.length ?? 0}:${waitingFor.data.cards.join(",")}`;
      return <HeroEventModal key={heroEventKey} data={waitingFor.data} />;
    }
    case "WardDiscardChoice": {
      if (!canActForWaitingState) return null;
      // A server that doesn't send the origin keeps the Ward title it always had.
      const isWard = waitingFor.data.pending_effect.payment_kind !== "unless";
      return (
        <DiscardModal
          key={waitingFor.data.cards.join(",")}
          data={{ ...waitingFor.data, count: 1 }}
          title={t(isWard ? "cardChoice.discard.titleWard" : "cardChoice.discard.titleUnless")}
          reason={t(isWard ? "cardChoice.discard.reason.ward" : "cardChoice.discard.reason.unless")}
        />
      );
    }
    case "WardSacrificeChoice":
      if (!canActForWaitingState) return null;
      return null;
    case "UnlessBounceChoice":
      return null;
    case "AssignCombatDamage":
      if (!canActForWaitingState) return null;
      // Per-prompt key: sequential trample attackers (e.g. many creatures under
      // Stonehoof Chieftain) produce back-to-back AssignCombatDamage prompts of
      // the same type. Without a key React reuses the instance, so its internal
      // `submitted` guard stays true and later prompts render nothing.
      return <DamageAssignmentModal key={waitingFor.data.attacker_id} data={waitingFor.data} />;
    case "AssignBlockerDamage":
      if (!canActForWaitingState) return null;
      return (
        <BlockerDamageAssignmentModal key={waitingFor.data.blocker_id} data={waitingFor.data} />
      );
    case "DistributeAmong":
      if (!canActForWaitingState) return null;
      return <DistributeAmongModal data={waitingFor.data} />;
    case "MoveCountersDistribution":
      if (!canActForWaitingState) return null;
      return <MoveCountersDistributionModal data={waitingFor.data} />;
    case "RemoveCountersChoice":
      if (!canActForWaitingState) return null;
      return <RemoveCountersModal key={promptIdentity} data={waitingFor.data} />;
    case "RetargetChoice":
      if (!canActForWaitingState) return null;
      // CR 115.7: Single-target retargets are picked directly on the board via
      // TargetingOverlay. "Choose new targets" (`All`) and "change a target to this
      // creature" (`ForcedTo`) are answered per target and need the dialog.
      if (waitingFor.data.scope.type === "Single") return null;
      // CR 800.4a: a player leaving can change the offer while it is open, so a
      // choice made for the earlier prompt is not carried over.
      return <RetargetChoiceModal key={promptIdentity} data={waitingFor.data} />;
    case "ProliferateChoice":
      if (!canActForWaitingState) return null;
      return <ProliferateModal data={waitingFor.data} />;
    case "TimeTravelChoice":
      if (!canActForWaitingState) return null;
      return (
        <ProliferateModal
          data={waitingFor.data}
          variant={
            waitingFor.data.phase === "Add"
              ? "timeTravelAdd"
              : "timeTravelRemove"
          }
        />
      );
    case "ChooseObjectsSelection":
      if (!canActForWaitingState) return null;
      // CR 608.2d: a single pick is answered on the board via TargetingOverlay;
      // only multi-pick selections need the list.
      if (waitingFor.data.max === 1) return null;
      return (
        <ProliferateModal data={waitingFor.data} variant="chooseObjects" />
      );
    case "CategoryChoice":
      if (!canActForWaitingState) return null;
      return <CategoryChoiceModal data={waitingFor.data} />;
    case "EachPlayerCopyChosenSelection":
      if (!canActForWaitingState) return null;
      return <EachPlayerCopyChosenModal data={waitingFor.data} />;
    case "ManifestDreadChoice":
      if (!canActForWaitingState) return null;
      return <ManifestDreadModal data={waitingFor.data} />;
    case "ChooseDungeon":
      if (!canActForWaitingState) return null;
      return <DungeonChoiceModal data={waitingFor.data} />;
    case "ChooseDungeonRoom":
      if (!canActForWaitingState) return null;
      return <RoomChoiceModal data={waitingFor.data} />;
    case "ChooseRingBearer":
      return null;
    case "LearnChoice":
      if (!canActForWaitingState) return null;
      return <LearnModal data={waitingFor.data} />;
    case "ChooseManaColor":
      if (!canActForWaitingState) return null;
      return <ManaColorChoiceModal data={waitingFor.data} />;
    case "SpecializeColor":
      if (!canActForWaitingState) return null;
      return <SpecializeColorModal data={waitingFor.data} />;
    case "ChooseRoomDoor":
      if (!canActForWaitingState) return null;
      return <RoomDoorChoiceModal data={waitingFor.data} />;
    default:
      return null;
  }
}

// ── Learn Modal ────────────────────────────────────────────────────────────

// CR 701.48a: "Learn" means "You may discard a card. If you do, draw a card. If
// you didn't discard a card, you may reveal a Lesson card you own from outside
// the game and put it into your hand." The second mode (revealing a Lesson from
// outside the game) is engine-deferred, so this modal renders only the rummage
// (discard-then-draw) and skip branches. Selecting a card dispatches a Rummage
// LearnOption (engine discards then draws); skipping dispatches Skip (no-op).
function LearnModal({ data }: { data: LearnChoice["data"] }) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();
  const [selected, setSelected] = useState<ObjectId | null>(null);

  const handleRummage = useCallback(() => {
    if (selected !== null) {
      dispatch({
        type: "LearnDecision",
        data: { choice: { type: "Rummage", data: { card_id: selected } } },
      });
    }
  }, [dispatch, selected]);

  const handleSkip = useCallback(() => {
    dispatch({ type: "LearnDecision", data: { choice: { type: "Skip" } } });
  }, [dispatch]);

  if (!objects) return null;

  return (
    <ChoiceOverlay
      title={t("cardChoice.learn.title")}
      subtitle={t("cardChoice.learn.subtitle")}
      footer={
        <div className="mx-auto flex w-full max-w-xl flex-col gap-2">
          <ConfirmButton
            onClick={handleRummage}
            disabled={selected === null}
            label={t("cardChoice.learn.labelRummage")}
          />
          <CancelButton
            onClick={handleSkip}
            label={t("cardChoice.learn.labelSkip")}
          />
        </div>
      }
    >
      <ScrollableCardStrip>
        {data.hand_cards.map((id, index) => {
          const obj = objects[id];
          if (!obj) return null;
          const isSelected = selected === id;
          return (
            <motion.button
              key={id}
              type="button"
              aria-label={obj.name}
              className={`relative rounded-lg transition ${
                isSelected
                  ? "z-10 ring-2 ring-emerald-400/80"
                  : "ring-1 ring-white/10 hover:ring-white/35"
              }`}
              initial={{ opacity: 0, y: 40, scale: 0.9 }}
              animate={{ opacity: 1, y: 0, scale: 1 }}
              transition={{ delay: 0.1 + index * 0.08, duration: 0.35 }}
              whileHover={{ scale: 1.05, y: -6 }}
              onClick={() => setSelected(id)}
              {...hoverProps(id)}
            >
              <CardImage {...objectImageProps(obj)} size="normal" />
              {/* Over the card, as every strip draws its selection: below lg
                  the strip sizes its cards to fill its height, so anything
                  stacked under a card would be cut off. The label wraps inside
                  a narrow card rather than spilling onto its neighbours. */}
              {isSelected && (
                <div className="absolute inset-0 flex items-center justify-center rounded-lg bg-emerald-500/20">
                  <span className="rounded-full bg-emerald-500/90 px-3 py-1 text-center text-xs font-bold text-white [overflow-wrap:anywhere]">
                    {t("cardChoice.badges.selected")}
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

// ── Search Modal ─────────────────────────────────────────────────────────────

function SearchModal({ data }: { data: SearchChoice["data"] }) {
  const source = useGameStore((s) => s.gameState?.derived?.choice_source);
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const lookedAt = useGameStore(
    (s) =>
      s.gameState?.active_library_searches?.[
        data.player.toString() as SerializedPlayerIdKey
      ]?.looked_at,
  );
  const hoverProps = useInspectHoverProps();
  const isCompactHeight = useIsCompactHeight();
  const [selectedOrder, setSelectedOrder] = useState<ObjectId[]>([]);
  const isOrdered = data.ordering_hint === "OrderedToLibraryTop";
  // The engine records every card the searching player looked at. `cards`
  // remains the legal-selection subset; rendering the full engine-provided
  // look set lets a library-search modal show the remaining library while
  // keeping non-matching cards unselectable. Put the legal candidates first
  // so the cards the player can choose are immediately visible.
  const displayedCards = lookedAt
    ? Array.from(
        new Set([
          ...data.cards,
          ...lookedAt.map(([, , identity]) => identity.object_id),
        ]),
      )
    : data.cards;
  const selectableCards = new Set(data.cards);
  const { sort, setSort, query, setQuery, ordered: visibleCards } =
    useCardOrganizer({
      cards: displayedCards,
      objects: objects ?? {},
    });
  const countValid = searchChoiceAllowsPartialFind(data)
    ? selectedOrder.length <= data.count
    : selectedOrder.length === data.count;
  const subtitle = searchChoiceSubtitle(data, t);

  useEffect(() => {
    setSelectedOrder([]);
    setQuery("");
  }, [data, setQuery]);

  const toggleSelect = useCallback(
    (id: ObjectId) => {
      setSelectedOrder((prev) => {
        const selectedIndex = prev.indexOf(id);
        if (selectedIndex >= 0) {
          return prev.filter((selectedId) => selectedId !== id);
        } else if (prev.length < data.count) {
          return [...prev, id];
        }
        return prev;
      });
    },
    [data.count],
  );

  const handleConfirm = useCallback(() => {
    if (countValid) {
      dispatch({
        type: "SelectCards",
        data: { cards: selectedOrder },
      });
    }
  }, [countValid, dispatch, selectedOrder]);

  if (!objects) return null;

  const body = (
    <div className="flex min-h-0 flex-1 flex-col gap-2">
      <CardOrganizerToolbar
        className="mx-auto flex items-center gap-2 text-xs text-slate-300"
        sort={sort}
        onSortChange={setSort}
        query={query}
        onQueryChange={setQuery}
        showSort={false}
        showQuery
      />
      <ChoiceCards
        cards={visibleCards}
        renderCard={(id, entry) => {
          const obj = objects[id];
          if (!obj) return null;
          const selectedIndex = selectedOrder.indexOf(id);
          const isSelected = selectedIndex >= 0;
          const isSelectable = selectableCards.has(id);
          return (
            <motion.button
              disabled={!isSelectable}
              className={`relative shrink-0 rounded-lg transition ${
                isSelected
                  ? "z-10 ring-2 ring-emerald-400/80"
                  : isSelectable
                    ? "hover:shadow-[0_0_16px_rgba(200,200,255,0.3)]"
                    : "cursor-not-allowed opacity-40 grayscale"
              }`}
              {...entry}
              animate={{
                opacity: isSelected ? 1 : isSelectable ? 0.7 : 0.4,
                y: 0,
                scale: 1,
              }}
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
                    {isOrdered
                      ? formatTopdeckOrderLabel(selectedIndex, t)
                      : t("cardChoice.badges.choose")}
                  </span>
                </div>
              )}
            </motion.button>
          );
        }}
      />
      {isOrdered && (
        <PlacementOrderStrip
          order={selectedOrder}
          onReorder={(next) =>
            setSelectedOrder((current) => isReorderOf(current, next) ? next : current)
          }
          end="top"
        />
      )}
    </div>
  );

  // On a short screen (a landscape phone) every line of chrome takes height
  // from the cards. One header line carries the instruction, with "Search
  // Library" before it because the instruction alone does not say where the
  // cards come from, and the confirm sits at the end of that line. The filter
  // row stays as it is.
  if (isCompactHeight) {
    return (
      <ChoiceOverlay
        source={source}
        title={t("choiceOverlay.titleWithInstruction", {
          title: t("cardChoice.search.title"),
          instruction: subtitle,
        })}
        headerActions={<ChoiceHeaderConfirm onClick={handleConfirm} disabled={!countValid} />}
      >
        {body}
      </ChoiceOverlay>
    );
  }

  return (
    <ChoiceOverlay
      source={source}
      title={t("cardChoice.search.title")}
      subtitle={subtitle}
      footer={<ConfirmButton onClick={handleConfirm} disabled={!countValid} />}
    >
      {body}
    </ChoiceOverlay>
  );
}

function SearchPartitionModal({
  data,
}: {
  data: SearchPartitionChoice["data"];
}) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();
  const [selectedSet, setSelectedSet] = useState<Set<ObjectId>>(new Set());
  const countValid = selectedSet.size === data.primary_count;
  const tappedText = data.primary_enter_tapped
    ? t("cardChoice.searchPartition.tapped")
    : "";
  const primaryText = t(
    `cardChoice.searchPartition.zones.${data.primary_destination}`,
  );
  const restText = t(
    `cardChoice.searchPartition.zones.${data.rest_destination}`,
  );

  useEffect(() => {
    setSelectedSet(new Set());
  }, [data]);

  const toggleSelect = useCallback(
    (id: ObjectId) => {
      setSelectedSet((prev) => {
        const next = new Set(prev);
        if (next.has(id)) {
          next.delete(id);
        } else if (next.size < data.primary_count) {
          next.add(id);
        }
        return next;
      });
    },
    [data.primary_count],
  );

  const handleConfirm = useCallback(() => {
    if (countValid) {
      dispatch({
        type: "SelectCards",
        data: { cards: Array.from(selectedSet) },
      });
    }
  }, [countValid, dispatch, selectedSet]);

  if (!objects) return null;

  return (
    <ChoiceOverlay
      title={t("cardChoice.searchPartition.title")}
      subtitle={t("cardChoice.searchPartition.subtitle", {
        count: data.primary_count,
        tapped: tappedText,
        primary: primaryText,
        rest: restText,
      })}
      footer={<ConfirmButton onClick={handleConfirm} disabled={!countValid} />}
    >
      <ScrollableCardStrip>
        {data.cards.map((id, index) => {
          const obj = objects[id];
          if (!obj) return null;
          const isSelected = selectedSet.has(id);
          return (
            <motion.button
              key={id}
              className={`relative shrink-0 rounded-lg transition ${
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
                    {t("cardChoice.badges.battlefield")}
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

/**
 * Stable string key for an `OutsideGameChoiceEntry`. Sideboard and face-up
 * exile entries share the modal's selection state, so their identities must
 * not collide as raw numbers — namespacing by source variant keeps the two
 * pools disjoint.
 */
function entryKey(entry: OutsideGameChoiceEntry): string {
  switch (entry.source.type) {
    case "Sideboard":
      return `sb:${entry.source.data.sideboard_index}`;
    case "FaceUpExile":
      return `fx:${entry.source.data.object_id}`;
    case "BoosterPack":
      return `bp:${entry.source.data.pack_slot}`;
    case "Companion":
      return "companion";
    case "LimitedBasicLand":
      return `basic:${entry.source.data.land_type}`;
  }
}

/**
 * Lower an `OutsideGameChoiceEntry` to the wire-format `OutsideGameSelection`
 * the engine consumes. Sideboard entries strip the embedded `CardFace`; exile
 * entries pass through their `object_id` unchanged.
 */
function entryToSelection(entry: OutsideGameChoiceEntry): OutsideGameSelection {
  switch (entry.source.type) {
    case "Sideboard":
      return {
        type: "Sideboard",
        data: { sideboard_index: entry.source.data.sideboard_index },
      };
    case "FaceUpExile":
      return {
        type: "FaceUpExile",
        data: { object_id: entry.source.data.object_id },
      };
    case "BoosterPack":
      return {
        type: "BoosterPack",
        data: { pack_slot: entry.source.data.pack_slot },
      };
    case "Companion":
      return { type: "Companion" };
    case "LimitedBasicLand":
      return {
        type: "LimitedBasicLand",
        data: { land_type: entry.source.data.land_type },
      };
  }
}

function entryMaxCopies(entry: OutsideGameChoiceEntry): number {
  return entry.max_selectable ?? entry.count;
}

function OutsideGameModal({ data }: { data: OutsideGameChoice["data"] }) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();
  // Map keyed by `entryKey(entry)` → number of copies the user has selected.
  const [selectedCounts, setSelectedCounts] = useState<Map<string, number>>(
    new Map(),
  );

  const isDifferentNames = data.selection_mode === "DifferentNames";
  const isRevealedSubset = data.stage?.type === "ChooseRevealedSubset";

  const entriesByKey = useMemo(() => {
    const map = new Map<string, OutsideGameChoiceEntry>();
    for (const entry of data.choices) {
      map.set(entryKey(entry), entry);
    }
    return map;
  }, [data.choices]);

  const selections: OutsideGameSelection[] = useMemo(
    () =>
      Array.from(selectedCounts.entries()).flatMap(([key, count]) => {
        const entry = entriesByKey.get(key);
        if (!entry) return [];
        const maxCopies = entryMaxCopies(entry);
        const clamped = Math.min(count, maxCopies);
        return Array.from({ length: clamped }, () => entryToSelection(entry));
      }),
    [entriesByKey, selectedCounts],
  );

  const { activeConflictKeys, hasSelectionConflict } = useMemo(() => {
    const keys = new Set<string>();
    let conflict = false;
    for (const [key, count] of selectedCounts.entries()) {
      if (count <= 0) continue;
      const entry = entriesByKey.get(key);
      if (!entry) continue;
      if (count > entryMaxCopies(entry)) {
        conflict = true;
      }
      for (const conflictKey of entry.conflict_keys ?? []) {
        if (keys.has(conflictKey)) {
          conflict = true;
        }
        keys.add(conflictKey);
      }
    }
    return { activeConflictKeys: keys, hasSelectionConflict: conflict };
  }, [entriesByKey, selectedCounts]);

  const minCount = data.up_to ? 0 : data.count;
  const countValid =
    selections.length >= minCount && selections.length <= data.count;
  const canConfirm = countValid && !hasSelectionConflict;

  const toggleSelect = useCallback(
    (key: string) => {
      setSelectedCounts((prev) => {
        const entry = entriesByKey.get(key);
        if (!entry) return prev;
        const maxCopies = entryMaxCopies(entry);
        if (maxCopies === 0) return prev;
        const next = new Map(prev);
        const current = next.get(key) ?? 0;
        const selectedTotal = Array.from(prev.values()).reduce(
          (sum, count) => sum + count,
          0,
        );
        if (current === 0) {
          const selectedConflictKeys = new Set<string>();
          for (const [selectedKey, count] of prev.entries()) {
            if (count <= 0) continue;
            const selectedEntry = entriesByKey.get(selectedKey);
            for (const conflictKey of selectedEntry?.conflict_keys ?? []) {
              selectedConflictKeys.add(conflictKey);
            }
          }
          if (
            (entry.conflict_keys ?? []).some((k) => selectedConflictKeys.has(k))
          ) {
            return prev;
          }
        }
        if (
          current > 0 &&
          (current >= maxCopies || selectedTotal >= data.count)
        ) {
          next.delete(key);
        } else if (selectedTotal < data.count) {
          next.set(key, current + 1);
        }
        return next;
      });
    },
    [data.count, entriesByKey],
  );

  const handleConfirm = useCallback(() => {
    if (canConfirm) {
      dispatch({
        type: "ChooseOutsideGameCards",
        data: { selections },
      });
    }
  }, [canConfirm, dispatch, selections]);

  return (
    <ChoiceOverlay
      title={
        isRevealedSubset
          ? t("cardChoice.outsideGame.titleRevealed")
          : t("cardChoice.outsideGame.title")
      }
      subtitle={
        isDifferentNames
          ? data.up_to
            ? t("cardChoice.outsideGame.subtitleUpToDifferentNames", {
                count: data.count,
              })
            : t("cardChoice.outsideGame.subtitleDifferentNames", {
                count: data.count,
              })
          : data.up_to
            ? t("cardChoice.outsideGame.subtitleUpTo", { count: data.count })
            : t("cardChoice.outsideGame.subtitleExact", { count: data.count })
      }
      footer={<ConfirmButton onClick={handleConfirm} disabled={!canConfirm} />}
    >
      <div className="flex max-h-[60vh] min-w-[280px] flex-col gap-2 overflow-y-auto p-1">
        {data.choices.map((entry) => {
          const key = entryKey(entry);
          const maxCopies = entryMaxCopies(entry);
          const selectedCount = Math.min(
            selectedCounts.get(key) ?? 0,
            maxCopies,
          );
          const isSelected = selectedCount > 0;
          const isConflicting =
            !isSelected &&
            (entry.conflict_keys ?? []).some((k) => activeConflictKeys.has(k));
          const isDisabled = maxCopies === 0 || isConflicting;
          const sourceLabel =
            entry.source.type === "FaceUpExile"
              ? t("outsideGame.fromExile")
              : entry.source.type === "Companion"
                ? t("outsideGame.fromCompanion")
              : entry.source.type === "LimitedBasicLand"
                ? t("outsideGame.fromBasicLandSupply")
              : entry.source.type === "BoosterPack"
                ? entry.source.data.origin.type === "Set"
                  ? t("outsideGame.fromBoosterPack", {
                      setCode: entry.source.data.origin.data,
                    })
                  : t("outsideGame.fromCubeBoosterPack")
                : t("outsideGame.fromSideboard");
          const inspectTarget =
            entry.source.type === "FaceUpExile"
              ? entry.source.data.object_id
              : entry.name;
          const exileObj =
            entry.source.type === "FaceUpExile"
              ? objects?.[entry.source.data.object_id]
              : undefined;
          const cardOracleId =
            entry.source.type === "FaceUpExile"
              ? undefined
              : (entry.source.data.card.scryfall_oracle_id ?? undefined);
          return (
            <button
              key={key}
              type="button"
              disabled={isDisabled}
              className={`flex items-center justify-between gap-3 rounded-md border px-3 py-2 text-left text-sm transition disabled:cursor-not-allowed disabled:opacity-40 ${
                isSelected
                  ? "border-emerald-400 bg-emerald-500/20 text-white"
                  : "border-white/15 bg-black/30 text-zinc-100 hover:bg-white/10"
              }`}
              onClick={() => toggleSelect(key)}
              {...hoverProps(inspectTarget, key)}
            >
              <div className="flex items-center gap-3">
                <div aria-hidden="true" className="shrink-0">
                  {exileObj ? (
                    <CardImage
                      {...objectImageProps(exileObj)}
                      size="small"
                      className="h-14 w-10 shrink-0 rounded"
                    />
                  ) : (
                    <CardImage
                      cardName={entry.name}
                      oracleId={cardOracleId}
                      faceIndex={0}
                      size="small"
                      className="h-14 w-10 shrink-0 rounded"
                    />
                  )}
                </div>
                <span className="flex flex-col">
                  <span>{entry.name}</span>
                  <span className="text-[10px] uppercase tracking-wide text-zinc-400">
                    {sourceLabel}
                  </span>
                </span>
              </div>
              <span className="text-xs text-zinc-400">
                {isSelected ? `${selectedCount}/` : ""}x{entry.count}
              </span>
            </button>
          );
        })}
      </div>
    </ChoiceOverlay>
  );
}

function outsideGameChoiceKey(data: OutsideGameChoice["data"]) {
  const choicesKey = data.choices
    .map(
      (entry) =>
        `${entryKey(entry)}:${entry.count}:${entry.max_selectable ?? ""}:${(entry.conflict_keys ?? []).join("|")}`,
    )
    .join(",");
  return `${data.player}:${data.source_id}:${data.count}:${data.up_to ?? false}:${data.destination}:${data.stage?.type ?? "Direct"}:${data.selection_mode ?? "Standard"}:${JSON.stringify(data.constraint ?? null)}:${choicesKey}`;
}

// ── Choose From Zone Modal ───────────────────────────────────────────────────

function ChooseFromZoneModal({ data }: { data: ChooseFromZoneChoice["data"] }) {
  const source = useGameStore((s) => s.gameState?.derived?.choice_source);
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();
  const [selectedSet, setSelectedSet] = useState<Set<ObjectId>>(new Set());
  const selectedIds = useMemo(() => Array.from(selectedSet), [selectedSet]);
  const selectionRule = data.constraint;
  const selectionValid =
    !!objects &&
    (() => {
      if (!selectionRule) return true;
      switch (selectionRule.type) {
        case "DistinctCardTypes":
          return canAssignDistinctCardTypes(
            objects,
            selectedIds,
            selectionRule.categories,
          );
        case "TotalManaValue":
        case "SharesQualities":
        case "MatchEachFilter":
          // The engine validates the selected set on submission.
          return true;
        default: {
          const exhaustive: never = selectionRule;
          return exhaustive;
        }
      }
    })();
  const countValid = data.up_to
    ? selectedSet.size <= data.count
    : selectedSet.size === data.count;
  const canConfirm = countValid && selectionValid;

  const toggleSelect = useCallback(
    (id: ObjectId) => {
      setSelectedSet((prev) => {
        const next = new Set(prev);
        if (next.has(id)) {
          next.delete(id);
        } else if (next.size < data.count) {
          next.add(id);
        }
        return next;
      });
    },
    [data.count],
  );

  const handleConfirm = useCallback(() => {
    if (canConfirm) {
      dispatch({
        type: "SelectCards",
        data: { cards: selectedIds },
      });
    }
  }, [canConfirm, dispatch, selectedIds]);

  if (!objects) return null;

  const subtitle =
    selectionRule?.type === "DistinctCardTypes"
      ? t("cardChoice.chooseFromZone.subtitleDistinctCardTypes", {
          count: data.count,
        })
      : data.up_to
        ? t("cardChoice.chooseFromZone.subtitleUpTo", { count: data.count })
        : t("cardChoice.chooseFromZone.subtitleExact", { count: data.count });

  return (
    <ChoiceOverlay
      source={source}
      title={t("cardChoice.chooseFromZone.title")}
      subtitle={subtitle}
      footer={<ConfirmButton onClick={handleConfirm} disabled={!canConfirm} />}
    >
      <PriorZoneChoices choices={data.prior_choices} />
      <ScrollableCardStrip>
        {data.cards.map((id, index) => {
          const obj = objects[id];
          if (!obj) return null;
          const isSelected = selectedSet.has(id);
          return (
            <motion.button
              key={id}
              className={`relative shrink-0 rounded-lg transition ${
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
              {!!data.prior_choices?.length && (
                <span className="relative z-10 block rounded bg-black/80 px-2 py-1 text-xs text-white">
                  {t("priorZoneChoices.object", { id })}
                </span>
              )}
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

// CR 701.4a: Behold a [quality] — the controller picks exactly ONE beholdable
// object from the engine-provided mixed-zone candidate list (permanents they
// control ∪ matching hand cards). Display-only: the engine supplies `choices`
// and enforces legality; clicking a card dispatches a single-object SelectCards.
// A chosen hand card is publicly revealed by the engine; a chosen permanent is
// already public. This modal never filters or derives eligibility.
function BeholdChoiceModal({ data }: { data: BeholdChoice["data"] }) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();

  const handleChoose = useCallback(
    (id: ObjectId) => {
      dispatch({ type: "SelectCards", data: { cards: [id] } });
    },
    [dispatch],
  );

  if (!objects) return null;

  return (
    <ChoiceOverlay
      title={t("cardChoice.behold.title")}
      subtitle={t("cardChoice.behold.subtitleChoose")}
    >
      <ScrollableCardStrip>
        {data.choices.map((id, index) => {
          const obj = objects[id];
          if (!obj) return null;
          return (
            <motion.button
              key={id}
              className="relative shrink-0 rounded-lg transition hover:shadow-[0_0_16px_rgba(200,200,255,0.3)]"
              initial={{ opacity: 0, y: 60, scale: 0.85 }}
              animate={{ opacity: 0.85, y: 0, scale: 1 }}
              transition={{ delay: 0.1 + index * 0.08, duration: 0.35 }}
              whileHover={{ scale: 1.05, y: -6, opacity: 1 }}
              onClick={() => handleChoose(id)}
              {...hoverProps(id)}
            >
              <CardImage
                {...objectImageProps(obj)}
                size="normal"
                className={CHOICE_CARD_IMAGE_CLASS}
              />
            </motion.button>
          );
        })}
      </ScrollableCardStrip>
    </ChoiceOverlay>
  );
}

// CR 701.71a: Empower Jace N — the controller picks exactly ONE Jace
// planeswalker token they control to receive N loyalty counters. Display-only:
// the engine supplies `choices` and `count` and enforces legality; clicking a
// token dispatches a single-object SelectCards.
function EmpowerJaceChoiceModal({ data }: { data: EmpowerJaceChoice["data"] }) {
  const { t } = useTranslation("game");
  return (
    <SingleObjectPickModal
      title={t("cardChoice.empowerJace.title")}
      subtitle={t("cardChoice.empowerJace.subtitle", { count: data.count })}
      choices={data.choices}
    />
  );
}

// CR 608.2f + CR 405.3: the controller of an ordered member loop picks which
// member is processed next — a spell copy, or a per-member instruction whose
// iterations pause for a payment. Display-only: the engine supplies `choices`
// and enforces legality; clicking a member dispatches a single-object
// SelectCards.
function MemberOrderChoiceModal({ data }: { data: MemberOrderChoice["data"] }) {
  const { t } = useTranslation("game");
  if (data.purpose === "SpellCopies") {
    return <CopyOrderChoiceModal choices={data.choices} />;
  }
  return (
    <SingleObjectPickModal
      title={t("cardChoice.memberOrder.title")}
      subtitle={t("cardChoice.memberOrder.subtitle")}
      choices={data.choices}
    />
  );
}

function CopyOrderChoiceModal({ choices }: { choices: ObjectId[] }) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();

  return (
    <ChoiceOverlay
      title={t("cardChoice.spellCopyOrder.title")}
      subtitle={t("cardChoice.spellCopyOrder.subtitle")}
    >
      <ScrollableCardStrip>
        {choices.map((id) => (
          <StackEntryButton
            key={id}
            id={id}
            onChoose={() => dispatch({ type: "SelectCards", data: { cards: [id] } })}
          />
        ))}
      </ScrollableCardStrip>
    </ChoiceOverlay>
  );
}

// One spell or ability on the stack, described by the engine, for a choice that
// names stack entries. `name` is what the entry stands for, if not its own source.
function StackEntryButton({
  id,
  name,
  onChoose,
}: {
  id: ObjectId;
  name?: string;
  onChoose: () => void;
}) {
  const { t } = useTranslation("game");
  const { contextLabels } = useTriggerContext(t);
  const derived = useGameStore((s) => s.gameState?.derived);
  const live = derived?.stack_entry_details?.[id];
  const row = live ?? derived?.departed_copy_order_details?.[id];

  return (
    <button
      type="button"
      className={menuButtonClass({
        tone: "slate",
        className: "w-56 shrink-0 flex-col !items-start gap-1 whitespace-normal text-left",
      })}
      onClick={onChoose}
    >
      <span>{name || row?.source_name || t("cardChoice.spellCopyOrder.unknownEntry")}</span>
      {name && row && name !== row.source_name && <span className="text-sm">{row.source_name}</span>}
      {row && <span className="text-xs">
        {live?.ability_kind ? formatStackAbilityKind(live.ability_kind, t) : row.kind_label}
      </span>}
      {row?.ability_description && (
        <span className="text-sm">{row.ability_description}</span>
      )}
      {live?.targets?.map(({ label }, index) => (
        <span key={index} className="text-sm">{label}</span>
      ))}
      {contextLabels(live?.trigger_context).map((label, index) => (
        <TriggerContextLabel key={index} label={label} />
      ))}
    </button>
  );
}

// A strip of engine-offered objects; clicking one dispatches it as a
// single-object SelectCards.
function SingleObjectPickModal({
  title,
  subtitle,
  choices,
}: {
  title: string;
  subtitle: string;
  choices: ObjectId[];
}) {
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();

  const handleChoose = useCallback(
    (id: ObjectId) => {
      dispatch({ type: "SelectCards", data: { cards: [id] } });
    },
    [dispatch],
  );

  if (!objects) return null;

  return (
    <ChoiceOverlay title={title} subtitle={subtitle}>
      <ScrollableCardStrip>
        {choices.map((id, index) => {
          const obj = objects[id];
          if (!obj) return null;
          return (
            <motion.button
              key={id}
              className="relative shrink-0 rounded-lg transition hover:shadow-[0_0_16px_rgba(200,200,255,0.3)]"
              initial={{ opacity: 0, y: 60, scale: 0.85 }}
              animate={{ opacity: 0.85, y: 0, scale: 1 }}
              transition={{ delay: 0.1 + index * 0.08, duration: 0.35 }}
              whileHover={{ scale: 1.05, y: -6, opacity: 1 }}
              onClick={() => handleChoose(id)}
              {...hoverProps(id)}
            >
              <CardImage
                {...objectImageProps(obj)}
                size="normal"
                className={CHOICE_CARD_IMAGE_CLASS}
              />
            </motion.button>
          );
        })}
      </ScrollableCardStrip>
    </ChoiceOverlay>
  );
}

function PairChoiceModal({ data }: { data: PairChoice["data"] }) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();

  const handleChoose = useCallback(
    (id: ObjectId | null) => {
      dispatch({
        type: "ChoosePair",
        data: { partner: id },
      });
    },
    [dispatch],
  );

  if (!objects) return null;

  return (
    <ChoiceOverlay
      title={t("cardChoice.pair.title")}
      subtitle={t("cardChoice.pair.subtitle")}
      footer={
        <div className="mx-auto w-full max-w-xl">
          <CancelButton
            onClick={() => handleChoose(null)}
            label={t("cardChoice.buttons.decline")}
          />
        </div>
      }
    >
      <ScrollableCardStrip>
        {data.choices.map((id) => {
          const obj = objects[id];
          if (!obj) return null;
          return (
            <motion.button
              key={id}
              type="button"
              className="relative flex-shrink-0 rounded-lg border-2 border-transparent transition hover:border-emerald-400"
              onClick={() => handleChoose(id)}
              {...hoverProps(id)}
            >
              <CardImage
                {...objectImageProps(obj)}
                className={CHOICE_CARD_IMAGE_CLASS}
              />
            </motion.button>
          );
        })}
      </ScrollableCardStrip>
    </ChoiceOverlay>
  );
}

function EffectZoneModal({ data }: { data: EffectZoneChoice["data"] }) {
  const source = useGameStore((s) => s.gameState?.derived?.choice_source);
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();
  const isCompactHeight = useIsCompactHeight();
  const [selected, setSelected] = useState<ObjectId[]>([]);
  const isTapUntapChoice =
    data.effect_kind === "Untap" || data.effect_kind === "Tap";
  const isAttachChoice = data.effect_kind === "Attach";
  // The engine's `effect_kind` names a resolution-time cast pick (a linked
  // exile pool, a hand or a looked-at library); it casts, it moves nothing.
  const isCastChoice = data.effect_kind === "CastFromZone";
  const isSacrifice =
    data.zone === "Battlefield" &&
    data.destination == null &&
    !isAttachChoice &&
    !isTapUntapChoice &&
    !isCastChoice;
  const isUpTo = data.up_to === true;
  const minCount = data.min_count ?? 0;

  const toggleSelect = useCallback(
    (id: ObjectId) => {
      setSelected((prev) => {
        if (prev.includes(id)) return prev.filter((selectedId) => selectedId !== id);
        return prev.length < data.count ? [...prev, id] : prev;
      });
    },
    [data.count],
  );

  const handleConfirm = useCallback(() => {
    dispatch({
      type: "SelectCards",
      data: { cards: selected },
    });
  }, [dispatch, selected]);

  if (!objects) return null;

  const isLibraryPosition = data.effect_kind === "PutAtLibraryPosition";
  const isBottomdeck =
    isLibraryPosition && data.library_position?.type === "Bottom";
  const isTopdeck = isLibraryPosition && !isBottomdeck;
  const isLibraryOrder = isTopdeck || isBottomdeck;
  const mode: EffectZoneMode = isTapUntapChoice
    ? data.effect_kind === "Untap"
      ? "Untap"
      : "Tap"
    : isAttachChoice
      ? "Attach"
    : isCastChoice
      ? "Cast"
    : isSacrifice
      ? "Sacrifice"
      : isBottomdeck
        ? "Bottomdeck"
        : isTopdeck
          ? "Topdeck"
          : data.destination === "Hand"
            ? "Hand"
            : data.destination === "Exile"
              ? "Exile"
              : "Battlefield";
  const visualClasses = EFFECT_ZONE_VISUAL_CLASSES[mode];
  const selectedOrder = isLibraryOrder ? selected : [];
  const selectedOrderLabels = selectedOrder.map((_, index) =>
    isBottomdeck
      ? formatBottomdeckOrderLabel(index, selectedOrder.length, t)
      : formatTopdeckOrderLabel(index, t),
  );
  const isReady = isUpTo
    ? selected.length >= minCount && selected.length <= data.count
    : selected.length === data.count;
  const subtitleKey: ParseKeys<"game"> = isUpTo
    ? minCount > 0
      ? `cardChoice.effectZone.subtitle${mode}Range`
      : `cardChoice.effectZone.subtitle${mode}UpTo`
    : `cardChoice.effectZone.subtitle${mode}Exact`;
  const title = t(`cardChoice.effectZone.title${mode}`);
  const subtitle = t(subtitleKey, { min: minCount, count: data.count });
  // Skip or Decline when the prompt may end with nothing chosen.
  const declineLabel =
    selected.length === 0 && isUpTo && minCount === 0
      ? isSacrifice
        ? t("cardChoice.effectZone.labelSkip")
        : t("cardChoice.effectZone.labelDecline")
      : null;
  // Only a library-order choice has order labels, so an empty list means no order.
  const orderLabel =
    selectedOrderLabels.length === 0
      ? null
      : isTopdeck
        ? t("cardChoice.effectZone.labelPutOnTop", {
            order: selectedOrderLabels.join(" -> "),
          })
        : t("cardChoice.effectZone.labelPutOnBottom", {
            order: selectedOrderLabels.join(" -> "),
          });
  const countLabel = t(EFFECT_ZONE_ACTION_LABEL_KEYS[mode], {
    selected: selected.length,
    count: data.count,
  });
  const actionLabel = declineLabel ?? orderLabel ?? countLabel;

  const choices = (
    <ChoiceCards
      cards={data.cards}
      renderCard={(id, entry) => {
        const obj = objects[id];
        if (!obj) return null;
        const isSelected = selected.includes(id);
        const selectedIndex = selectedOrder.indexOf(id);
        const badgeLabel =
          isLibraryOrder && selectedIndex >= 0
            ? isBottomdeck
              ? formatBottomdeckOrderLabel(selectedIndex, selectedOrder.length, t)
              : formatTopdeckOrderLabel(selectedIndex, t)
            : t(EFFECT_ZONE_BADGE_KEYS[mode]);
        return (
          <motion.button
            className={`relative rounded-lg transition ${
              isSelected
                ? `z-10 ring-2 ${visualClasses.ring}`
                : "hover:shadow-[0_0_16px_rgba(200,200,255,0.3)]"
            }`}
            {...entry}
            animate={{ opacity: isSelected ? 1 : 0.7, y: 0, scale: 1 }}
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
              <div
                className={`absolute inset-0 flex items-center justify-center rounded-lg ${visualClasses.overlay}`}
              >
                <span
                  className={`rounded-full px-3 py-1 text-xs font-bold text-white ${visualClasses.badge}`}
                >
                  {badgeLabel}
                </span>
              </div>
            )}
          </motion.button>
        );
      }}
    />
  );
  const position = data.library_position?.type;
  const canReorderPlacement = isLibraryOrder && (position == null || position === "Top" || position === "Bottom");
  const body = canReorderPlacement ? (
    <div className="flex min-h-0 flex-1 flex-col gap-2">
      {choices}
      <PlacementOrderStrip
        order={selectedOrder}
        onReorder={(next) =>
          setSelected((current) => isReorderOf(current, next) ? next : current)
        }
        end={isBottomdeck ? "bottom" : "top"}
      />
    </div>
  ) : choices;

  // On a short screen (a landscape phone) every line of chrome takes height
  // from the cards. One header line carries the instruction alone: every
  // effect-zone title ("Exile", "Put on Library", "Return", ...) only names
  // the action the instruction already states. The confirm sits at the end of
  // that line. It counts the selection, or reads Skip or Decline, but never
  // spells out a library order: each chosen card's badge already shows its
  // place, and a label that grew with every pick would push the instruction
  // beside it onto a second line, taking height from the cards mid-choice.
  if (isCompactHeight) {
    return (
      <ChoiceOverlay
        source={source}
        title={subtitle}
        headerActions={
          <ChoiceHeaderConfirm onClick={handleConfirm} disabled={!isReady} label={declineLabel ?? countLabel} />
        }
      >
        {body}
      </ChoiceOverlay>
    );
  }

  return (
    <ChoiceOverlay
      source={source}
      title={title}
      subtitle={subtitle}
      footer={
        <ConfirmButton
          onClick={handleConfirm}
          disabled={!isReady}
          label={actionLabel}
        />
      }
    >
      {body}
    </ChoiceOverlay>
  );
}

function formatTopdeckOrderLabel(index: number, t: TFunction<"game">): string {
  switch (index) {
    case 0:
      return t("cardChoice.effectZone.orderTop");
    case 1:
      return t("cardChoice.effectZone.orderSecond");
    case 2:
      return t("cardChoice.effectZone.orderThird");
    case 3:
      return t("cardChoice.effectZone.orderFourth");
    case 4:
      return t("cardChoice.effectZone.orderFifth");
    default:
      return t("cardChoice.effectZone.orderPosition", { position: index + 1 });
  }
}

function formatBottomdeckOrderLabel(
  index: number,
  total: number,
  t: TFunction<"game">,
): string {
  const positionFromBottom = Math.max(0, total - 1 - index);
  switch (positionFromBottom) {
    case 0:
      return t("cardChoice.effectZone.orderBottom");
    case 1:
      return t("cardChoice.effectZone.orderSecond");
    case 2:
      return t("cardChoice.effectZone.orderThird");
    case 3:
      return t("cardChoice.effectZone.orderFourth");
    case 4:
      return t("cardChoice.effectZone.orderFifth");
    default:
      return t("cardChoice.effectZone.orderPosition", {
        position: positionFromBottom + 1,
      });
  }
}

function DrawnThisTurnTopdeckModal({
  data,
}: {
  data: DrawnThisTurnTopdeckChoice["data"];
}) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();
  const [selected, setSelected] = useState<ObjectId[]>([]);

  const toggleSelect = useCallback(
    (id: ObjectId) => {
      setSelected((prev) => {
        if (prev.includes(id)) return prev.filter((selectedId) => selectedId !== id);
        return prev.length < data.count ? [...prev, id] : prev;
      });
    },
    [data.count],
  );

  const handleConfirm = useCallback(() => {
    dispatch({
      type: "SelectCards",
      data: { cards: selected },
    });
  }, [dispatch, selected]);

  if (!objects) return null;

  const payments = data.count - selected.length;
  const actionLabel =
    selected.length === 0
      ? t("cardChoice.drawnThisTurn.labelPayLife", {
          life: payments * data.life_payment,
        })
      : t("cardChoice.drawnThisTurn.labelConfirm", {
          selected: selected.length,
          count: data.count,
        });
  const disabled = selected.length < data.min_count || selected.length > data.count;

  return (
    <ChoiceOverlay
      title={t("cardChoice.drawnThisTurn.title")}
      subtitle={t("cardChoice.drawnThisTurn.subtitle", {
        count: data.count,
        life: data.life_payment,
      })}
      footer={
        <ConfirmButton
          onClick={handleConfirm}
          disabled={disabled}
          label={actionLabel}
        />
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
                  ? "z-10 ring-2 ring-sky-300/80"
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
                <div className="absolute inset-0 flex items-center justify-center rounded-lg bg-sky-500/20">
                  <span className="rounded-full bg-sky-500/90 px-3 py-1 text-xs font-bold text-white">
                    {t("cardChoice.badges.top")}
                  </span>
                </div>
              )}
            </motion.button>
          );
        })}
      </ScrollableCardStrip>
      <PlacementOrderStrip
        order={selected}
        onReorder={(next) =>
          setSelected((current) => isReorderOf(current, next) ? next : current)
        }
        end="top"
      />
    </ChoiceOverlay>
  );
}

// ── Sacrifice Modal ──────────────────────────────────────────────────────────

function SacrificeModal({ data }: { data: PayCost["data"] }) {
  const { t } = useTranslation("game");
  let subtitle = t("cardChoice.sacrifice.subtitle", { count: data.count });
  if (data.min_count < data.count) {
    subtitle =
      data.min_count === 0
        ? t("cardChoice.effectZone.subtitleSacrificeUpTo", { count: data.count })
        : t("cardChoice.sacrifice.subtitleRange", {
            min: data.min_count,
            max: data.count,
          });
  }
  return (
    <PermanentCostModal
      data={data}
      minSelections={data.min_count}
      choices={data.choices}
      title={t("cardChoice.sacrifice.title")}
      subtitle={subtitle}
      label={t("cardChoice.badges.sacrifice")}
      selectedClassName="z-10 ring-2 ring-red-400/80"
      overlayClassName="absolute inset-0 flex items-center justify-center rounded-lg bg-red-500/20"
      badgeClassName="rounded-full bg-red-500/90 px-3 py-1 text-xs font-bold text-white"
    />
  );
}

function SacrificeForManaAbilityModal({ data }: { data: PayCost["data"] }) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();
  const [selected, setSelected] = useState<Set<ObjectId>>(new Set());

  const toggleSelect = useCallback(
    (id: ObjectId) => {
      setSelected((prev) => {
        const next = new Set(prev);
        if (next.has(id)) {
          next.delete(id);
        } else if (next.size < data.count) {
          next.add(id);
        }
        return next;
      });
    },
    [data.count],
  );

  const handleConfirm = useCallback(() => {
    dispatch({ type: "SelectCards", data: { cards: Array.from(selected) } });
  }, [dispatch, selected]);

  if (!objects) return null;

  const isReady = selected.size === data.count;

  return (
    <ChoiceOverlay
      title={t("cardChoice.sacrifice.title")}
      subtitle={t("cardChoice.sacrifice.subtitle", { count: data.count })}
      footer={
        <ConfirmButton
          onClick={handleConfirm}
          disabled={!isReady}
          label={t("cardChoice.buttons.sacrificeCount", {
            selected: selected.size,
            count: data.count,
          })}
        />
      }
    >
      <ScrollableCardStrip>
        {data.choices.map((id, index) => {
          const obj = objects[id];
          if (!obj) return null;
          const isSelected = selected.has(id);
          return (
            <motion.button
              key={id}
              className={`relative rounded-lg transition ${
                isSelected
                  ? "z-10 ring-2 ring-red-400/80"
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
                <div className="absolute inset-0 flex items-center justify-center rounded-lg bg-red-500/20">
                  <span className="rounded-full bg-red-500/90 px-3 py-1 text-xs font-bold text-white">
                    {t("cardChoice.badges.sacrifice")}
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

// ── Exile For Mana Ability Modal ──────────────────────────────────────────────

function ExileForManaAbilityModal({
  data,
  zone,
}: {
  data: PayCost["data"];
  zone: Zone;
}) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();
  const [selected, setSelected] = useState<Set<ObjectId>>(new Set());

  const toggleSelect = useCallback(
    (id: ObjectId) => {
      setSelected((prev) => {
        const next = new Set(prev);
        if (next.has(id)) next.delete(id);
        else if (next.size < data.count) next.add(id);
        return next;
      });
    },
    [data.count],
  );

  const handleConfirm = useCallback(() => {
    dispatch({ type: "SelectCards", data: { cards: Array.from(selected) } });
  }, [dispatch, selected]);

  if (!objects) return null;

  const isReady = selected.size === data.count;
  const sourceLabel = t(`cardChoice.exileForManaAbility.sources.${zone}`);

  return (
    <ChoiceOverlay
      title={t("cardChoice.exileForManaAbility.title")}
      subtitle={t("cardChoice.exileForManaAbility.subtitle", {
        count: data.count,
        source: sourceLabel,
      })}
      footer={
        <ConfirmButton
          onClick={handleConfirm}
          disabled={!isReady}
          label={t("cardChoice.buttons.exileCount", {
            selected: selected.size,
            count: data.count,
          })}
        />
      }
    >
      <ScrollableCardStrip>
        {data.choices.map((id, index) => {
          const obj = objects[id];
          if (!obj) return null;
          const isSelected = selected.has(id);
          return (
            <motion.button
              key={id}
              className={`relative rounded-lg transition ${isSelected ? "z-10 ring-2 ring-amber-400/80" : "hover:shadow-[0_0_16px_rgba(200,200,255,0.3)]"}`}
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
                <div className="absolute inset-0 flex items-center justify-center rounded-lg bg-amber-500/20">
                  <span className="rounded-full bg-amber-500/90 px-3 py-1 text-xs font-bold text-white">
                    {t("cardChoice.badges.exile")}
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

// ── Multi-Target Selection Modal ──────────────────────────────────────────────

function MultiTargetSelectionModal({
  data,
}: {
  data: MultiTargetSelection["data"];
}) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();
  const [selected, setSelected] = useState<Set<ObjectId>>(new Set());

  const toggleSelect = useCallback(
    (id: ObjectId) => {
      setSelected((prev) => {
        const next = new Set(prev);
        if (next.has(id)) next.delete(id);
        else if (next.size < data.max_targets) next.add(id);
        return next;
      });
    },
    [data.max_targets],
  );

  const handleConfirm = useCallback(() => {
    dispatch({ type: "SelectCards", data: { cards: Array.from(selected) } });
  }, [dispatch, selected]);

  if (!objects) return null;

  const isReady =
    selected.size >= data.min_targets && selected.size <= data.max_targets;
  const subtitle =
    data.min_targets === data.max_targets
      ? t("cardChoice.multiTarget.subtitleExact", { count: data.max_targets })
      : t("cardChoice.multiTarget.subtitleRange", {
          min: data.min_targets,
          max: data.max_targets,
        });

  return (
    <ChoiceOverlay
      title={t("cardChoice.multiTarget.title")}
      subtitle={subtitle}
      footer={
        <ConfirmButton
          onClick={handleConfirm}
          disabled={!isReady}
          label={t("cardChoice.buttons.confirmCount", {
            selected: selected.size,
            count: data.max_targets,
          })}
        />
      }
    >
      <ScrollableCardStrip>
        {data.legal_targets.map((id, index) => {
          const obj = objects[id];
          if (!obj) return null;
          const isSelected = selected.has(id);
          return (
            <motion.button
              key={id}
              className={`relative rounded-lg transition ${isSelected ? "z-10 ring-2 ring-cyan-400/80" : "hover:shadow-[0_0_16px_rgba(200,200,255,0.3)]"}`}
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
                <div className="absolute inset-0 flex items-center justify-center rounded-lg bg-cyan-500/20">
                  <span className="rounded-full bg-cyan-500/90 px-3 py-1 text-xs font-bold text-white">
                    {t("cardChoice.badges.target")}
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

// ── Paradigm Cast Offer Modal ─────────────────────────────────────────────────

function ParadigmCastOfferModal({ offers }: { offers: ObjectId[] }) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();

  const handleSelect = useCallback(
    (id: ObjectId) =>
      dispatch({ type: "CastParadigmCopy", data: { source: id } }),
    [dispatch],
  );
  const handlePass = useCallback(
    () => dispatch({ type: "PassParadigmOffer" }),
    [dispatch],
  );

  if (!objects) return null;

  return (
    <ChoiceOverlay
      title={t("cardChoice.paradigm.title")}
      subtitle={t("cardChoice.paradigm.subtitle")}
      footer={
        <div className="mx-auto flex w-full max-w-xl gap-2">
          <div className="flex-1">
            <CancelButton
              onClick={handlePass}
              label={t("cardChoice.buttons.pass")}
            />
          </div>
        </div>
      }
    >
      <ScrollableCardStrip>
        {offers.map((id, index) => {
          const obj = objects[id];
          if (!obj) return null;
          return (
            <motion.button
              key={id}
              className="relative rounded-lg transition hover:shadow-[0_0_16px_rgba(200,200,255,0.3)]"
              initial={{ opacity: 0, y: 60, scale: 0.85 }}
              animate={{ opacity: 1, y: 0, scale: 1 }}
              transition={{ delay: 0.1 + index * 0.08, duration: 0.35 }}
              whileHover={{ scale: 1.05, y: -6 }}
              onClick={() => handleSelect(id)}
              {...hoverProps(id)}
            >
              <CardImage
                {...objectImageProps(obj)}
                size="normal"
                className={CHOICE_CARD_IMAGE_CLASS}
              />
            </motion.button>
          );
        })}
      </ScrollableCardStrip>
    </ChoiceOverlay>
  );
}

// ── Pay Mana Ability Mana Modal ───────────────────────────────────────────────

function ReturnToHandModal({ data }: { data: PayCost["data"] }) {
  const { t } = useTranslation("game");
  return (
    <PermanentCostModal
      data={data}
      choices={data.choices}
      title={t("cardChoice.returnToHand.title")}
      subtitle={t("cardChoice.returnToHand.subtitle", { count: data.count })}
      label={t("cardChoice.badges.return")}
      selectedClassName="z-10 ring-2 ring-sky-300/80"
      overlayClassName="absolute inset-0 flex items-center justify-center rounded-lg bg-sky-500/20"
      badgeClassName="rounded-full bg-sky-500/90 px-3 py-1 text-xs font-bold text-white"
    />
  );
}

function RemoveCounterModal({ data }: { data: PayCost["data"] }) {
  const { t } = useTranslation("game");
  const isAmongObjects =
    data.kind.type === "RemoveCounter" &&
    data.kind.selection === "AmongObjects";
  if (isAmongObjects) {
    return <RemoveCounterDistributionCostModal data={data} />;
  }
  return (
    <PermanentCostModal
      data={data}
      choices={data.choices}
      title={t("cardChoice.removeCounter.title")}
      subtitle={t("cardChoice.removeCounter.subtitle")}
      label={t("cardChoice.removeCounter.label")}
      maxSelections={isAmongObjects ? data.count : 1}
      minSelections={isAmongObjects ? data.min_count : 1}
      labelCount={isAmongObjects ? data.count : 1}
      selectedClassName="z-10 ring-2 ring-violet-300/80"
      overlayClassName="absolute inset-0 flex items-center justify-center rounded-lg bg-violet-500/20"
      badgeClassName="rounded-full bg-violet-500/90 px-3 py-1 text-xs font-bold text-white"
    />
  );
}

function RemoveCounterDistributionCostModal({
  data,
}: {
  data: PayCost["data"];
}) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const budgets = useGameStore((s) => s.gameState?.derived?.counter_removal_cost_budgets);
  const allowsCancelCast = useAllowsCancelCast();
  const hoverProps = useInspectHoverProps();
  const [amounts, setAmounts] = useState<Record<string, number>>({});

  useEffect(() => {
    setAmounts({});
  }, [data]);

  if (data.kind.type !== "RemoveCounter") return null;
  if (!objects) return null;

  const counterKind = data.kind;
  const requiredCount = data.kind.count;
  const assigned = Object.values(amounts).reduce(
    (sum, amount) => sum + amount,
    0,
  );
  const remaining = requiredCount - assigned;
  const isReady = budgets !== undefined && assigned === requiredCount;

  const amountKey = (id: ObjectId, counterType: CounterType) =>
    `${id}:${counterType}`;

  const setAmount = (
    id: ObjectId,
    counterType: CounterType,
    value: number,
    max: number,
  ) => {
    setAmounts((prev) => ({
      ...prev,
      [amountKey(id, counterType)]: Math.max(0, Math.min(max, value)),
    }));
  };

  const handleConfirm = () => {
    if (!isReady || !budgets) return;
    const distribution = budgets
      .flatMap(({ object_id, counters }) => counters.map(([counter_type]) => ({
        object_id,
        counter_type,
        count: amounts[amountKey(object_id, counter_type)] ?? 0,
      })))
      .filter((choice) => choice.count > 0);
    dispatch({
      type: "ChooseRemoveCounterCostDistribution",
      data: { distribution },
    });
  };

  const canCancel = allowsCancelCast ?? true;
  const confirm = (
    <ConfirmButton
      onClick={handleConfirm}
      disabled={!isReady}
      label={t("cardChoice.buttons.labelCount", {
        label: t("cardChoice.removeCounter.label"),
        selected: assigned,
        count: requiredCount,
      })}
    />
  );

  return (
    <ChoiceOverlay
      title={t("cardChoice.removeCounter.title")}
      subtitle={t("cardChoice.removeCounter.subtitle")}
      footer={
        canCancel ? (
          <CostActionFooter onCancel={() => dispatch({ type: "CancelCast" })}>
            {confirm}
          </CostActionFooter>
        ) : (
          confirm
        )
      }
    >
      <ScrollableCardStrip>
        {budgets?.map(({ object_id: id, counters: entries }, index) => {
          const obj = objects[id];
          if (!obj) return null;
          const selectedAmount = entries.reduce(
            (sum, [counterType]) =>
              sum + (amounts[amountKey(id, counterType)] ?? 0),
            0,
          );
          return (
            <motion.div
              key={id}
              className="relative shrink-0 rounded-lg transition hover:shadow-[0_0_16px_rgba(200,200,255,0.3)]"
              initial={{ opacity: 0, y: 60, scale: 0.85 }}
              animate={{
                opacity: selectedAmount > 0 ? 1 : 0.7,
                y: 0,
                scale: 1,
              }}
              transition={{ delay: 0.1 + index * 0.08, duration: 0.35 }}
              whileHover={{ scale: 1.05, y: -6 }}
              {...hoverProps(id)}
            >
              <CardImage
                {...objectImageProps(obj)}
                size="normal"
                className={CHOICE_CARD_IMAGE_CLASS}
              />
              <div className="absolute inset-x-2 bottom-2 flex flex-col gap-1 rounded-lg bg-gray-950/85 px-2 py-1">
                {entries.map(([counterType, maxAmount]) => {
                  const key = amountKey(id, counterType);
                  const amount = amounts[key] ?? 0;
                  return (
                    <div
                      key={key}
                      className="flex items-center justify-center gap-2"
                    >
                      {counterKind.counter_type.type === "Any" && (
                        <span className="w-14 truncate text-xs font-semibold text-gray-200">
                          {formatCounterType(counterType)}
                        </span>
                      )}
                      <button
                        type="button"
                        className="h-7 w-7 rounded-full bg-gray-700 text-sm font-bold text-white disabled:opacity-40"
                        onClick={() =>
                          setAmount(id, counterType, amount - 1, maxAmount)
                        }
                        disabled={amount <= 0}
                      >
                        -
                      </button>
                      <span className="w-8 text-center text-sm font-bold text-white">
                        {amount}
                      </span>
                      <button
                        type="button"
                        className="h-7 w-7 rounded-full bg-gray-700 text-sm font-bold text-white disabled:opacity-40"
                        onClick={() =>
                          setAmount(id, counterType, amount + 1, maxAmount)
                        }
                        disabled={remaining <= 0 || amount >= maxAmount}
                      >
                        +
                      </button>
                    </div>
                  );
                })}
              </div>
            </motion.div>
          );
        })}
      </ScrollableCardStrip>
    </ChoiceOverlay>
  );
}

function PermanentCostModal({
  data,
  choices,
  title,
  subtitle,
  label,
  minSelections,
  maxSelections,
  labelCount,
  selectedClassName,
  overlayClassName,
  badgeClassName,
}: {
  data: PayCost["data"];
  choices: ObjectId[];
  title: string;
  subtitle: string;
  label: string;
  minSelections?: number;
  maxSelections?: number;
  labelCount?: number;
  selectedClassName: string;
  overlayClassName: string;
  badgeClassName: string;
}) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const allowsCancelCast = useAllowsCancelCast();
  const hoverProps = useInspectHoverProps();
  const [selected, setSelected] = useState<Set<ObjectId>>(new Set());
  const minCount = minSelections ?? data.count;
  const maxCount = maxSelections ?? data.count;
  const confirmCount = labelCount ?? data.count;

  const toggleSelect = useCallback(
    (id: ObjectId) => {
      setSelected((prev) => {
        const next = new Set(prev);
        if (next.has(id)) {
          next.delete(id);
        } else if (next.size < maxCount) {
          next.add(id);
        }
        return next;
      });
    },
    [maxCount],
  );

  const handleConfirm = useCallback(() => {
    dispatch({
      type: "SelectCards",
      data: { cards: Array.from(selected) },
    });
  }, [dispatch, selected]);

  const handleCancel = useCallback(() => {
    dispatch({ type: "CancelCast" });
  }, [dispatch]);

  if (!objects) return null;

  const isReady = selected.size >= minCount && selected.size <= maxCount;
  const canCancel = allowsCancelCast ?? true;
  const confirm = (
    <ConfirmButton
      onClick={handleConfirm}
      disabled={!isReady}
      label={t("cardChoice.buttons.labelCount", {
        label,
        selected: selected.size,
        count: confirmCount,
      })}
    />
  );

  return (
    <ChoiceOverlay
      title={title}
      subtitle={subtitle}
      footer={
        canCancel ? (
          <CostActionFooter onCancel={handleCancel}>{confirm}</CostActionFooter>
        ) : (
          confirm
        )
      }
    >
      <ScrollableCardStrip>
        {choices.map((id, index) => {
          const obj = objects[id];
          if (!obj) return null;
          const isSelected = selected.has(id);
          return (
            <motion.button
              key={id}
              className={`relative rounded-lg transition ${
                isSelected
                  ? selectedClassName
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
                <div className={overlayClassName}>
                  <span className={badgeClassName}>{label}</span>
                </div>
              )}
            </motion.button>
          );
        })}
      </ScrollableCardStrip>
    </ChoiceOverlay>
  );
}

// ── Exile from Graveyard Modal (Escape cost) ────────────────────────────────

// ── Shared exile-for-cost modal (graveyard and hand variants share this) ─────

function ExileForCostModal({
  cards,
  count,
  minCount = count,
  title,
  subtitle,
  confirmLabel = "Exile",
}: {
  cards: ObjectId[];
  count: number;
  minCount?: number;
  title: string;
  subtitle: string;
  confirmLabel?: string;
}) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const allowsCancelCast = useAllowsCancelCast();
  const hoverProps = useInspectHoverProps();
  const [selected, setSelected] = useState<Set<ObjectId>>(new Set());

  const toggleSelect = useCallback(
    (id: ObjectId) => {
      setSelected((prev) => {
        const next = new Set(prev);
        if (next.has(id)) {
          next.delete(id);
        } else if (next.size < count) {
          next.add(id);
        }
        return next;
      });
    },
    [count],
  );

  const handleConfirm = useCallback(() => {
    dispatch({
      type: "SelectCards",
      data: { cards: Array.from(selected) },
    });
  }, [dispatch, selected]);

  const handleCancel = useCallback(() => {
    dispatch({ type: "CancelCast" });
  }, [dispatch]);

  if (!objects) return null;

  const isReady = selected.size >= minCount && selected.size <= count;
  const canCancel = allowsCancelCast ?? true;
  const confirm = (
    <ConfirmButton
      onClick={handleConfirm}
      disabled={!isReady}
      label={t("cardChoice.buttons.labelCount", {
        label: confirmLabel,
        selected: selected.size,
        count,
      })}
    />
  );

  return (
    <ChoiceOverlay
      title={title}
      subtitle={subtitle}
      footer={
        canCancel ? (
          <CostActionFooter onCancel={handleCancel}>{confirm}</CostActionFooter>
        ) : (
          confirm
        )
      }
    >
      <ScrollableCardStrip>
        {cards.map((id, index) => {
          const obj = objects[id];
          if (!obj) return null;
          const isSelected = selected.has(id);
          return (
            <motion.button
              key={id}
              className={`relative rounded-lg transition ${
                isSelected
                  ? "z-10 ring-2 ring-purple-400/80"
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
                <div className="absolute inset-0 flex items-center justify-center rounded-lg bg-purple-500/20">
                  <span className="rounded-full bg-purple-500/90 px-3 py-1 text-xs font-bold text-white">
                    {confirmLabel}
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

function ExileForCostDispatch({
  data,
  zone,
}: {
  data: PayCost["data"];
  zone: ExileCostSourceZone;
}) {
  const { t } = useTranslation("game");
  let title: string;
  let sourceLabel: string;
  switch (zone) {
    case "Hand":
      title = t("cardChoice.exileForCost.titleAlternative");
      sourceLabel = t("cardChoice.exileForCost.sourceHand");
      break;
    case "Graveyard":
      title = t("cardChoice.exileForCost.titleEscape");
      sourceLabel = t("cardChoice.exileForCost.sourceGraveyard");
      break;
  }
  return (
    <ExileForCostModal
      cards={data.choices}
      count={data.count}
      title={title}
      subtitle={t("cardChoice.exileForCost.subtitle", {
        count: data.count,
        source: sourceLabel,
      })}
      confirmLabel={t("cardChoice.badges.exile")}
    />
  );
}

function BeholdModal({
  data,
  action,
}: {
  data: PayCost["data"];
  action: "ChooseOrReveal" | "ExileChosen";
}) {
  const { t } = useTranslation("game");
  const exilesChosen = action === "ExileChosen";
  return (
    <ExileForCostModal
      cards={data.choices}
      count={data.count}
      title={t("cardChoice.behold.title")}
      subtitle={
        exilesChosen
          ? t("cardChoice.behold.subtitleExile")
          : t("cardChoice.behold.subtitleChoose")
      }
      confirmLabel={
        exilesChosen
          ? t("cardChoice.behold.labelExile")
          : t("cardChoice.behold.labelBehold")
      }
    />
  );
}

function RevealForCostModal({ data }: { data: PayCost["data"] }) {
  const { t } = useTranslation("game");
  return (
    <ExileForCostModal
      cards={data.choices}
      count={data.count}
      minCount={data.count}
      title={t("cardChoice.reveal.titleReveal")}
      subtitle={t("cardChoice.reveal.subtitleChoose")}
      confirmLabel={t("cardChoice.badges.reveal")}
    />
  );
}

// CR 118.3 + CR 601.2b + CR 605.3b: single dispatch for the unified `PayCost`
// state — branch on `kind.type` to the matching cost-selection modal. The
// `key` forces a fresh selection set when the prompt identity or cost step changes.
function PayCostDispatch({ data, promptKey }: { data: PayCost["data"]; promptKey: string }) {
  const { t } = useTranslation("game");
  const isManaAbility = data.resume.type === "ManaAbility";
  switch (data.kind.type) {
    case "Discard":
      return (
        <DiscardModal
          key={promptKey}
          data={{ ...data, cards: data.choices }}
          title={
            isManaAbility
              ? t("cardChoice.discard.titleManaAbility")
              : t("cardChoice.discard.titleAdditionalCost")
          }
          reason={
            isManaAbility
              ? t("cardChoice.discard.reason.manaAbility")
              : t("cardChoice.discard.reason.additionalCost")
          }
          canCancel={!isManaAbility}
        />
      );
    case "Reveal":
      return <RevealForCostModal key={promptKey} data={data} />;
    case "Sacrifice":
      return isManaAbility ? (
        <SacrificeForManaAbilityModal key={promptKey} data={data} />
      ) : (
        <SacrificeModal key={promptKey} data={data} />
      );
    case "ReturnToHand":
      return <ReturnToHandModal key={promptKey} data={data} />;
    case "RemoveCounter":
      return <RemoveCounterModal key={promptKey} data={data} />;
    case "TapCreatures":
    case "PutCounters":
      // Tap-creature and put-counter costs are resolved by battlefield clicks +
      // TargetingOverlay, not a modal (mirrors the pre-collapse behavior).
      return null;
    case "Behold":
      return <BeholdModal key={promptKey} data={data} action={data.kind.action} />;
    case "ExileFromZone":
      return <ExileForCostDispatch key={promptKey} data={data} zone={data.kind.zone} />;
    case "PutIntoLibrary":
      return <PutIntoLibraryCostModal key={promptKey} data={data} position={data.kind.position} />;
    case "ExileMaterials":
      return <CraftMaterialsModal key={promptKey} data={data} />;
    case "ExilePermanent":
      return <ExilePermanentForCostModal key={promptKey} data={data} />;
    case "ExileFromManaZone":
      return <ExileForManaAbilityModal key={promptKey} data={data} zone={data.kind.zone} />;
  }
}

// CR 118.3 + CR 401.4: Put cards from your hand or graveyard on the top or
// bottom of your library as an activation cost (Penance, Battlefield Scrounger).
// The order shown is the order submitted: the first card ends up nearest the top.
function PutIntoLibraryCostModal({
  data,
  position,
}: {
  data: PayCost["data"];
  position: LibraryPosition;
}) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const allowsCancelCast = useAllowsCancelCast();
  const hoverProps = useInspectHoverProps();
  const [selected, setSelected] = useState<ObjectId[]>([]);

  if (!objects) return null;

  const isBottom = position.type === "Bottom";
  const mode: EffectZoneMode = isBottom ? "Bottomdeck" : "Topdeck";
  const visualClasses = EFFECT_ZONE_VISUAL_CLASSES[mode];
  const orderLabels = selected.map((_, index) =>
    isBottom
      ? formatBottomdeckOrderLabel(index, selected.length, t)
      : formatTopdeckOrderLabel(index, t),
  );
  const order = orderLabels.join(" -> ");
  const countLabel = t(EFFECT_ZONE_ACTION_LABEL_KEYS[mode], {
    selected: selected.length,
    count: data.count,
  });
  const orderLabel = isBottom
    ? t("cardChoice.effectZone.labelPutOnBottom", { order })
    : t("cardChoice.effectZone.labelPutOnTop", { order });

  const toggleSelect = (id: ObjectId) =>
    setSelected((current) => {
      if (current.includes(id)) return current.filter((selectedId) => selectedId !== id);
      return current.length < data.count ? [...current, id] : current;
    });

  const confirm = (
    <ConfirmButton
      onClick={() => dispatch({ type: "SelectCards", data: { cards: selected } })}
      disabled={selected.length !== data.count}
      label={selected.length === 0 ? countLabel : orderLabel}
    />
  );

  return (
    <ChoiceOverlay
      title={t(`cardChoice.effectZone.title${mode}`)}
      subtitle={t(`cardChoice.effectZone.subtitle${mode}Exact`, { count: data.count })}
      footer={
        (allowsCancelCast ?? true) ? (
          <CostActionFooter onCancel={() => dispatch({ type: "CancelCast" })}>{confirm}</CostActionFooter>
        ) : (
          confirm
        )
      }
    >
      <div className="flex min-h-0 flex-1 flex-col gap-2">
        <ChoiceCards
          cards={data.choices}
          renderCard={(id, entry) => {
            const obj = objects[id];
            if (!obj) return null;
            const selectedIndex = selected.indexOf(id);
            const isSelected = selectedIndex >= 0;
            return (
              <motion.button
                className={`relative rounded-lg transition ${
                  isSelected
                    ? `z-10 ring-2 ${visualClasses.ring}`
                    : "hover:shadow-[0_0_16px_rgba(200,200,255,0.3)]"
                }`}
                {...entry}
                animate={{ opacity: isSelected ? 1 : 0.7, y: 0, scale: 1 }}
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
                  <div
                    className={`absolute inset-0 flex items-center justify-center rounded-lg ${visualClasses.overlay}`}
                  >
                    <span
                      className={`rounded-full px-3 py-1 text-xs font-bold text-white ${visualClasses.badge}`}
                    >
                      {orderLabels[selectedIndex]}
                    </span>
                  </div>
                )}
              </motion.button>
            );
          }}
        />
        {data.count > 1 && (
          <PlacementOrderStrip
            order={selected}
            onReorder={(next) =>
              setSelected((current) => (isReorderOf(current, next) ? next : current))
            }
            end={isBottom ? "bottom" : "top"}
          />
        )}
      </div>
    </ChoiceOverlay>
  );
}

// CR 601.2h + CR 701.13: Exile a battlefield permanent you control as an
// additional/alternative casting cost (Food Chain class; Lunar Hatchling's
// escape "Exile a land you control"). Reuses the generic `ExileForCostModal`
// primitive (same as Craft / Behold / ExileFromZone). The cost is a mandatory
// fixed-count exile (`min_count == count`); the engine supplies the eligible
// battlefield permanents in `choices`.
function ExilePermanentForCostModal({ data }: { data: PayCost["data"] }) {
  const { t } = useTranslation("game");
  const exact = data.min_count === data.count;
  return (
    <ExileForCostModal
      cards={data.choices}
      count={data.count}
      minCount={data.min_count}
      title={t("cardChoice.exilePermanent.title")}
      subtitle={
        exact
          ? t("cardChoice.exilePermanent.subtitle", { count: data.count })
          : t("cardChoice.exilePermanent.subtitleRange", {
              min: data.min_count,
              count: data.count,
            })
      }
      confirmLabel={t("cardChoice.badges.exile")}
    />
  );
}

// CR 702.167a/b: Craft materials exile. Reuses the generic `ExileForCostModal`
// primitive (same as Behold / ExileFromZone). Exact costs surface
// `min_count == count`; "one or more" costs surface a lower `min_count` and use
// every engine-supplied eligible object as the maximum.
function CraftMaterialsModal({ data }: { data: PayCost["data"] }) {
  const { t } = useTranslation("game");
  const exact = data.min_count === data.count;
  return (
    <ExileForCostModal
      cards={data.choices}
      count={data.count}
      minCount={data.min_count}
      title={t("cardChoice.craft.title")}
      subtitle={
        exact
          ? t("cardChoice.craft.subtitle", { count: data.count })
          : t("cardChoice.craft.subtitleRange", {
              min: data.min_count,
              count: data.count,
            })
      }
      confirmLabel={t("cardChoice.badges.exile")}
    />
  );
}

function CollectEvidenceModal({
  data,
}: {
  data: CollectEvidenceChoice["data"];
}) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const manaValues = useManaValues();
  const allowsCancelCast = useAllowsCancelCast();
  const hoverProps = useInspectHoverProps();
  const [selected, setSelected] = useState<Set<ObjectId>>(new Set());

  const toggleSelect = useCallback((id: ObjectId) => {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) {
        next.delete(id);
      } else {
        next.add(id);
      }
      return next;
    });
  }, []);

  const handleConfirm = useCallback(() => {
    dispatch({
      type: "SelectCards",
      data: { cards: Array.from(selected) },
    });
  }, [dispatch, selected]);

  const handleCancel = useCallback(() => {
    dispatch({ type: "CancelCast" });
  }, [dispatch]);

  if (!objects) return null;

  const total = Array.from(selected).reduce((sum, id) => sum + (manaValues[id] ?? 0), 0);
  // CR 701.59a: adds the engine-published card values for display and compares the sum with the published minimum; the engine re-validates the selection on SelectCards.
  const isReady = total >= data.minimum_mana_value;
  // CR 608.2d + CR 701.59b: evidence collected by a resolving ability is not a
  // cost that can be backed out of; the engine rejects CancelCast for it.
  const canCancel = allowsCancelCast ?? (data.resume.type !== "Resolution");
  const confirm = (
    <ConfirmButton
      onClick={handleConfirm}
      disabled={!isReady}
      label={t("cardChoice.buttons.collectCount", {
        total,
        minimum: data.minimum_mana_value,
      })}
    />
  );

  return (
    <ChoiceOverlay
      title={t("cardChoice.collectEvidence.title")}
      subtitle={t("cardChoice.collectEvidence.subtitle", {
        minimum: data.minimum_mana_value,
      })}
      footer={
        canCancel ? (
          <CostActionFooter onCancel={handleCancel}>{confirm}</CostActionFooter>
        ) : (
          confirm
        )
      }
    >
      <ScrollableCardStrip>
        {data.cards.map((id, index) => {
          const obj = objects[id];
          if (!obj) return null;
          const isSelected = selected.has(id);
          const manaValue = manaValues[id] ?? 0;
          return (
            <motion.button
              key={id}
              className={`relative rounded-lg transition ${
                isSelected
                  ? "z-10 ring-2 ring-amber-400/80"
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
              <div className="absolute left-2 top-2 rounded-full bg-black/75 px-2 py-1 text-xs font-semibold text-white">
                MV {manaValue}
              </div>
              {isSelected && (
                <div className="absolute inset-0 flex items-center justify-center rounded-lg bg-amber-500/20">
                  <span className="rounded-full bg-amber-500/90 px-3 py-1 text-xs font-bold text-white">
                    {t("cardChoice.badges.evidence")}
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

// ── Discard to Hand Size Modal ───────────────────────────────────────────────

function DiscardModal({
  source,
  data,
  title,
  reason,
  canCancel: canCancelProp = false,
}: {
  source?: ChoiceSourceView;
  data: { cards: ObjectId[]; count: number } & {
    up_to?: boolean;
    min_count?: number;
    unless_filter?: TargetFilter;
  };
  title?: string;
  /**
   * Why the prompt asks for a discard (Ward, Connive, a cost), when its title
   * says more than the instruction. A short screen drops the title and puts
   * the reason before the instruction instead.
   */
  reason?: string;
  canCancel?: boolean;
}) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const allowsCancelCast = useAllowsCancelCast();
  const hoverProps = useInspectHoverProps(undefined, "pointerHover");
  const isCompactHeight = useIsCompactHeight();
  const [selected, setSelected] = useState<Set<ObjectId>>(new Set());
  const hasUnlessOption = data.unless_filter != null;
  const isUpTo = data.up_to === true;
  const canCancel = canCancelProp && allowsCancelCast !== false;
  // Engine-supplied floor of an "up to" discard ("discard one or more"); 0 when absent.
  // Display only: it words the subtitle, and the engine's preview decides readiness.
  const minCount = data.min_count ?? 0;
  const selectInteractionId = useGameStore((s) => selectionInteractionId(s.viewerInteraction));

  // Keep-mode is offered only for fixed-count exact discards with room to keep
  // (covers DiscardToHandSize + exact DiscardChoice/ConniveDiscard; hidden for
  // WardDiscardChoice count=1 and up-to/unless modes).
  const keepEligible =
    !isUpTo && !hasUnlessOption && data.count > 1 && data.count < data.cards.length;
  const [keepMode, setKeepMode] = useState(false);
  const active = keepMode && keepEligible;
  const keepCap = data.cards.length - data.count;
  const cap = active ? keepCap : data.count;
  // A ranged ("up to") discard is ready only when the engine's selection preview says the
  // current selection is an answer it would accept; no answer yet means not ready.
  const rangedConfirmable = useSelectionPreview(
    isUpTo && !active ? selectInteractionId : null,
    selected,
  );

  const onToggleKeep = useCallback(() => {
    setKeepMode((m) => !m);
    setSelected(new Set());
  }, []);

  const handleConfirm = useCallback(() => {
    const cards = active
      ? data.cards.filter((id) => !selected.has(id))
      : Array.from(selected);
    dispatch({ type: "SelectCards", data: { cards } });
  }, [active, data.cards, dispatch, selected]);

  const handleCancel = useCallback(() => {
    dispatch({ type: "CancelCast" });
  }, [dispatch]);

  if (!objects) return null;

  // The engine's selection preview answers this (interaction.rs DiscardChoice projection); exact requires precisely count.
  // CR 608.2c: "discard N unless you discard a [type]" — accept 1 card OR count cards.
  // Keep-mode: keeping exactly keepCap leaves exactly `count` to discard.
  const isReady = active
    ? selected.size === keepCap
    : isUpTo
      ? rangedConfirmable
      : selected.size === data.count || (hasUnlessOption && selected.size === 1);

  const subtitle = active
    ? t("cardChoice.discard.subtitleKeep", { count: keepCap })
    : isUpTo && minCount > 0
      ? t("cardChoice.discard.subtitleMin", { count: minCount })
      : isUpTo
        ? t("cardChoice.discard.subtitleUpTo", { count: data.count })
        : hasUnlessOption
          ? t("cardChoice.discard.subtitleUnless", { count: data.count })
          : t("cardChoice.discard.subtitleExact", { count: data.count });

  const tone = active
    ? EFFECT_ZONE_VISUAL_CLASSES.Battlefield // green ring/overlay/badge = "keep"
    : EFFECT_ZONE_VISUAL_CLASSES.Sacrifice; // red = "discard"
  const badgeLabel = active ? t("cardChoice.badges.keep") : t("cardChoice.badges.discard");
  const counterText = active
    ? t("cardChoice.bulk.counterKeep", { selected: selected.size, cap: keepCap })
    : t("cardChoice.bulk.counterDiscard", { selected: selected.size, cap: data.count });

  // The confirm button always shows the discard count (even in keep-mode where
  // `selected` tracks the keep set — invert to show how many will be discarded).
  const discardSelectedForLabel = active ? data.cards.length - selected.size : selected.size;
  const confirmLabel = t("cardChoice.buttons.discardCount", {
    selected: discardSelectedForLabel,
    count: data.count,
  });

  const keepToggle = keepEligible ? (
    <button
      type="button"
      className="rounded-md border border-emerald-400/40 bg-emerald-500/10 px-2 py-1 text-xs font-semibold text-emerald-200 hover:bg-emerald-500/20"
      onClick={onToggleKeep}
    >
      {active ? t("cardChoice.bulk.discardInstead") : t("cardChoice.bulk.keepInstead")}
    </button>
  ) : null;

  // The grid keeps its place in the tree under either header, so turning the
  // phone mid-prompt keeps its sort and grouping. On a short screen the
  // counter is left to screen readers while the confirm shows the same count;
  // in keep-mode the confirm still counts discards, so the keep count stays.
  const body = (
    <>
      {!isCompactHeight && keepToggle && <div className="px-1 pb-1">{keepToggle}</div>}
      <SelectableCardGrid
        cards={data.cards}
        objects={objects}
        value={selected}
        onChange={setSelected}
        cap={cap}
        tone={tone}
        badgeLabel={badgeLabel}
        counterText={counterText}
        hoverProps={hoverProps}
        onConfirm={handleConfirm}
        canConfirm={isReady}
        counterDisplay={isCompactHeight && !active ? "screenReaderOnly" : "visible"}
        toolbarControlSize={isCompactHeight ? "touch" : "standard"}
        toolbarStart={isCompactHeight ? keepToggle : null}
      />
    </>
  );

  // On a short screen (a landscape phone) every line of chrome takes height
  // from the cards, and the standard layout's title, instruction, counter and
  // footer confirm each repeat the discard. One header line carries the
  // instruction and a confirm that shows the count, and "Keep instead" joins
  // the toolbar row. The instruction stands in for the title, keeping the
  // reason a title names (Ward, Connive, a cost) in front of it.
  if (isCompactHeight) {
    return (
      <ChoiceOverlay
        source={source}
        title={
          reason
            ? t("cardChoice.discard.instructionWithReason", { reason, instruction: subtitle })
            : subtitle
        }
        headerActions={
          <>
            {canCancel && (
              <button
                type="button"
                onClick={handleCancel}
                className={menuButtonClass({ tone: "slate", size: "sm" })}
              >
                {t("choiceOverlay.cancel")}
              </button>
            )}
            <ChoiceHeaderConfirm onClick={handleConfirm} disabled={!isReady} label={confirmLabel} />
          </>
        }
      >
        {body}
      </ChoiceOverlay>
    );
  }

  return (
    <ChoiceOverlay
      source={source}
      title={title ?? t("cardChoice.discard.title")}
      subtitle={subtitle}
      footer={
        canCancel ? (
          <CostActionFooter onCancel={handleCancel}>
            <ConfirmButton onClick={handleConfirm} disabled={!isReady} label={confirmLabel} />
          </CostActionFooter>
        ) : (
          <ConfirmButton onClick={handleConfirm} disabled={!isReady} label={confirmLabel} />
        )
      }
    >
      {body}
    </ChoiceOverlay>
  );
}

// ── Turtle Team-Up Hero-Event Choice Modal ────────────────────────────────────

function HeroEventModal({
  data,
}: {
  data: Extract<WaitingFor, { type: "HeroEventChoice" }>["data"];
}) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();
  const [selected, setSelected] = useState<Set<ObjectId>>(new Set());
  const isUpTo = data.up_to === true;

  const handleConfirm = useCallback(() => {
    dispatch({ type: "SelectCards", data: { cards: Array.from(selected) } });
  }, [dispatch, selected]);

  if (!objects) return null;

  // Krang's Stratagem Oracle text ("As a team, the heroes discard a total of
  // two cards" — not CR 701.9b, which only covers who chooses the discarded
  // card): "up to N" allows min..=count (min floors the team contribution
  // where the engine sets one); exact requires precisely count.
  const min = data.min ?? 0;
  const isReady = isUpTo
    ? selected.size >= min && selected.size <= data.count
    : selected.size === data.count;

  let title: string;
  let subtitle: string;
  let badgeLabel: string;
  let tone: (typeof EFFECT_ZONE_VISUAL_CLASSES)[keyof typeof EFFECT_ZONE_VISUAL_CLASSES];
  let buttonLabel: string;
  switch (data.event.type) {
    case "ChromeOverload":
      title = t("cardChoice.heroEvent.chromeOverload.title");
      subtitle = t("cardChoice.heroEvent.chromeOverload.subtitle");
      badgeLabel = t("cardChoice.badges.sacrifice");
      tone = EFFECT_ZONE_VISUAL_CLASSES.Sacrifice;
      buttonLabel = t("cardChoice.buttons.sacrificeCount", {
        selected: selected.size,
        count: data.count,
      });
      break;
    case "KrangStratagem":
      title = t("cardChoice.heroEvent.krangStratagem.title");
      subtitle =
        isUpTo && min > 0
          ? t("cardChoice.heroEvent.krangStratagem.subtitleMin", {
              min,
              count: data.count,
              remaining: data.event.data.remaining,
            })
          : isUpTo
            ? t("cardChoice.heroEvent.krangStratagem.subtitleUpTo", {
                count: data.count,
                remaining: data.event.data.remaining,
              })
            : t("cardChoice.heroEvent.krangStratagem.subtitleExact", { count: data.count });
      badgeLabel = t("cardChoice.badges.discard");
      tone = EFFECT_ZONE_VISUAL_CLASSES.Sacrifice;
      buttonLabel = t("cardChoice.buttons.discardCount", {
        selected: selected.size,
        count: data.count,
      });
      break;
    case "Smackdown":
      title = t("cardChoice.heroEvent.smackdown.title");
      subtitle = t("cardChoice.heroEvent.smackdown.subtitle");
      badgeLabel = t("cardChoice.badges.destroy");
      tone = EFFECT_ZONE_VISUAL_CLASSES.Sacrifice;
      buttonLabel = t("cardChoice.buttons.confirmCount", {
        selected: selected.size,
        count: data.count,
      });
      break;
    case "RatKingRevolution":
      title = t("cardChoice.heroEvent.ratKingRevolution.title");
      subtitle = t("cardChoice.heroEvent.ratKingRevolution.subtitle");
      badgeLabel = t("cardChoice.badges.tap");
      tone = EFFECT_ZONE_VISUAL_CLASSES.Tap;
      buttonLabel = t("cardChoice.buttons.confirmCount", {
        selected: selected.size,
        count: data.count,
      });
      break;
    case "SavantiCurse":
      title = t("cardChoice.heroEvent.savantiCurse.title");
      subtitle = t("cardChoice.heroEvent.savantiCurse.subtitle", { count: data.count });
      badgeLabel = t("cardChoice.badges.return");
      tone = EFFECT_ZONE_VISUAL_CLASSES.Hand;
      buttonLabel = t("cardChoice.buttons.confirmCount", {
        selected: selected.size,
        count: data.count,
      });
      break;
    case "Infiltration":
      title = t("cardChoice.heroEvent.infiltration.title");
      subtitle = t("cardChoice.heroEvent.infiltration.subtitle");
      badgeLabel = t("cardChoice.badges.destroy");
      tone = EFFECT_ZONE_VISUAL_CLASSES.Sacrifice;
      buttonLabel = t("cardChoice.buttons.confirmCount", {
        selected: selected.size,
        count: data.count,
      });
      break;
    case "VillainMayhem":
      title = t("cardChoice.heroEvent.villainMayhem.title");
      subtitle = t("cardChoice.heroEvent.villainMayhem.subtitle", { count: data.count });
      badgeLabel = t("cardChoice.badges.keep");
      tone = EFFECT_ZONE_VISUAL_CLASSES.Battlefield;
      buttonLabel = t("cardChoice.buttons.confirmCount", {
        selected: selected.size,
        count: data.count,
      });
      break;
  }

  return (
    <ChoiceOverlay
      title={title}
      subtitle={subtitle}
      footer={<ConfirmButton onClick={handleConfirm} disabled={!isReady} label={buttonLabel} />}
    >
      <SelectableCardGrid
        cards={data.cards}
        objects={objects}
        value={selected}
        onChange={setSelected}
        cap={data.count}
        tone={tone}
        badgeLabel={badgeLabel}
        counterText={t("cardChoice.bulk.counterChoose", {
          selected: selected.size,
          cap: data.count,
        })}
        hoverProps={hoverProps}
        onConfirm={handleConfirm}
        canConfirm={isReady}
      />
    </ChoiceOverlay>
  );
}

// ── Legend Choice Modal ─────────────────────────────────────────────────────

function LegendChoiceModal({ data }: { data: ChooseLegend["data"] }) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const gameState = useGameStore((s) => s.gameState);
  const objects = gameState?.objects;
  const turnNumber = gameState?.turn_number;
  const legendCandidateIdentities = gameState?.derived?.legend_candidate_identities;
  const hoverProps = useInspectHoverProps();

  if (!objects) return null;

  return (
    <ChoiceOverlay
      title={t("cardChoice.legend.title")}
      subtitle={t("cardChoice.legend.subtitle", { name: data.legend_name })}
    >
      <ScrollableCardStrip>
        {data.candidates.map((id, index) => {
          const obj = objects[id];
          if (!obj) return null;
          const identity = legendCandidateIdentities?.[String(id)];
          if (!identity) return null;
          const isCurrentTurnEntry =
            turnNumber != null && obj.entered_battlefield_turn === turnNumber;
          const entryLabel = isCurrentTurnEntry
            ? t("cardChoice.legend.statusJustEntered")
            : t("cardChoice.legend.statusAlready");
          const identityLabel =
            identity === "Unknown"
              ? undefined
              : t(`cardChoice.legend.identity${identity}`);
          const ariaLabel = identityLabel
            ? t("cardChoice.legend.keepAria", {
                name: obj.name,
                status: entryLabel,
                identity: identityLabel,
              })
            : t("cardChoice.legend.keepAriaUnknown", {
                name: obj.name,
                status: entryLabel,
              });
          const isCopy = identity === "Copy" || identity === "TokenCopy";
          return (
            <motion.button
              key={id}
              aria-label={ariaLabel}
              className="relative rounded-lg transition hover:shadow-[0_0_16px_rgba(200,200,255,0.3)]"
              initial={{ opacity: 0, y: 60, scale: 0.85 }}
              animate={{ opacity: 0.85, y: 0, scale: 1 }}
              transition={{ delay: 0.1 + index * 0.08, duration: 0.35 }}
              whileHover={{ scale: 1.05, y: -6 }}
              onClick={() =>
                dispatch({ type: "ChooseLegend", data: { keep: id } })
              }
              {...hoverProps(id)}
            >
              <CardImage
                {...objectImageProps(obj)}
                size="normal"
                className={CHOICE_CARD_IMAGE_CLASS}
              />
              <div className="absolute top-2 left-1/2 flex -translate-x-1/2 flex-col items-center gap-1">
                <span
                  className={`whitespace-nowrap rounded-full px-2 py-0.5 text-[11px] font-bold text-white shadow ${
                    isCurrentTurnEntry ? "bg-amber-500/95" : "bg-sky-700/95"
                  }`}
                >
                  {entryLabel}
                </span>
                {identityLabel && (
                  <span
                    className={`whitespace-nowrap rounded-full px-2 py-0.5 text-[11px] font-bold text-white shadow ${
                      isCopy ? "bg-indigo-600/95" : "bg-emerald-600/95"
                    }`}
                  >
                    {identityLabel}
                  </span>
                )}
              </div>
            </motion.button>
          );
        })}
      </ScrollableCardStrip>
    </ChoiceOverlay>
  );
}

// ── Commander Zone Choice Modal (CR 903.9a) ───────────────────────────────

function CommanderZoneChoiceModal({
  data,
}: {
  data: CommanderZoneChoice["data"];
}) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();

  if (!objects) return null;

  const obj = objects[data.commander_id];
  const zoneName =
    data.current_zone.charAt(0).toUpperCase() + data.current_zone.slice(1);
  const commanderCardStyle = {
    "--card-w": "5.5rem",
    "--card-h": "7.7rem",
  } as CSSProperties;

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center px-4 py-6">
      <div className="absolute inset-0 bg-black/68" />
      <motion.div
        className="card-scale-reset relative w-full max-w-[34rem] overflow-hidden rounded-[12px] border border-white/10 bg-[#0b1020] shadow-[0_18px_48px_rgba(0,0,0,0.48)]"
        data-testid="commander-zone-choice-dialog"
        initial={{ opacity: 0, y: 18, scale: 0.98 }}
        animate={{ opacity: 1, y: 0, scale: 1 }}
        transition={{ duration: 0.22, ease: "easeOut" }}
      >
        <div className="border-b border-white/10 px-4 py-3">
          <div className="mb-1 text-[10px] font-bold uppercase tracking-[0.24em] text-slate-500">
            {t("choiceOverlay.eyebrow")}
          </div>
          <h2 className="text-lg font-semibold text-white">
            {t("cardChoice.commanderZone.title")}
          </h2>
          <p className="mt-1 text-sm leading-snug text-slate-400">
            {t("cardChoice.commanderZone.subtitle", {
              name: obj?.name ?? t("cardChoice.commanderZone.commanderFallback"),
              zone: zoneName,
            })}
          </p>
        </div>
        <div className="grid gap-4 px-4 py-4 sm:grid-cols-[auto_minmax(0,1fr)] sm:items-center">
          <motion.div
            className="relative mx-auto rounded-lg sm:mx-0"
            style={commanderCardStyle}
            initial={{ opacity: 0, y: 60, scale: 0.85 }}
            animate={{ opacity: 0.85, y: 0, scale: 1 }}
            transition={{ delay: 0.1, duration: 0.35 }}
            {...hoverProps(data.commander_id)}
          >
            <CardImage
              cardName={obj?.name ?? "Unknown"}
              ownerPrinting={obj?.printing}
              ownerPrintedRef={obj?.printed_ref}
              size="normal"
              className={CHOICE_CARD_IMAGE_CLASS}
            />
          </motion.div>
          <div className="grid min-w-0 gap-2">
            <button
              type="button"
              className={menuButtonClass({
                tone: "cyan",
                size: "md",
                className: "w-full justify-center",
              })}
              onClick={() =>
                dispatch({ type: "DecideOptionalEffect", data: { accept: true } })
              }
            >
              {t("cardChoice.commanderZone.labelCommandZone")}
            </button>
            <button
              type="button"
              className={menuButtonClass({
                tone: "amber",
                size: "md",
                className: "w-full justify-center",
              })}
              onClick={() =>
                dispatch({
                  type: "DecideOptionalEffect",
                  data: { accept: false },
                })
              }
            >
              {t("cardChoice.commanderZone.labelLeave", { zone: zoneName })}
            </button>
          </div>
        </div>
      </motion.div>
    </div>
  );
}

// ── Reveal Until Kept Choice Modal (CR 701.20a) ───────────────────────────

function RevealUntilKeptChoiceModal({
  data,
}: {
  data: RevealUntilKeptChoice["data"];
}) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();

  if (!objects) return null;

  const obj = objects[data.hit_card];
  const declineZone =
    data.decline_zone.charAt(0).toUpperCase() + data.decline_zone.slice(1);

  return (
    <ChoiceOverlay
      title={t("cardChoice.revealUntil.title")}
      subtitle={t("cardChoice.revealUntil.subtitle", {
        name: obj?.name ?? t("cardChoice.revealUntil.cardFallback"),
      })}
    >
      <div className="flex items-center gap-6">
        <motion.div
          className="relative rounded-lg"
          initial={{ opacity: 0, y: 60, scale: 0.85 }}
          animate={{ opacity: 0.85, y: 0, scale: 1 }}
          transition={{ delay: 0.1, duration: 0.35 }}
          {...hoverProps(data.hit_card)}
        >
          <CardImage
            cardName={obj?.name ?? "Unknown"}
            ownerPrinting={obj?.printing}
            ownerPrintedRef={obj?.printed_ref}
            size="normal"
            className={CHOICE_CARD_IMAGE_CLASS}
          />
        </motion.div>
        <div className="flex flex-col gap-3">
          <ConfirmButton
            label={t("cardChoice.revealUntil.labelBattlefield")}
            onClick={() =>
              dispatch({ type: "DecideOptionalEffect", data: { accept: true } })
            }
          />
          <ConfirmButton
            label={t("cardChoice.revealUntil.labelInto", { zone: declineZone })}
            onClick={() =>
              dispatch({
                type: "DecideOptionalEffect",
                data: { accept: false },
              })
            }
          />
        </div>
      </div>
    </ChoiceOverlay>
  );
}

// ── Repeat Decision Modal ──────────────────────────────────────────────────

function RepeatDecisionModal({
  data: _data,
}: {
  data: RepeatDecision["data"];
}) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();

  return (
    <ChoiceOverlay
      title={t("cardChoice.repeatProcess.title")}
      subtitle={t("cardChoice.repeatProcess.subtitle")}
    >
      <div className="flex flex-col gap-3">
        <ConfirmButton
          label={t("cardChoice.buttons.repeat")}
          onClick={() =>
            dispatch({ type: "DecideOptionalEffect", data: { accept: true } })
          }
        />
        <ConfirmButton
          label={t("cardChoice.buttons.stop")}
          onClick={() =>
            dispatch({ type: "DecideOptionalEffect", data: { accept: false } })
          }
        />
      </div>
    </ChoiceOverlay>
  );
}

// ── Damage Source Choice Modal ─────────────────────────────────────────────

function DamageSourceModal({ data }: { data: DamageSourceChoice["data"] }) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const departedNames = useGameStore((s) => s.gameState?.derived?.departed_damage_source_names);
  const hoverProps = useInspectHoverProps();

  if (!objects) return null;

  return (
    <ChoiceOverlay
      title={t("cardChoice.damageSource.title")}
      subtitle={t("cardChoice.damageSource.subtitle")}
    >
      <ScrollableCardStrip>
        {data.options.map((id, index) => {
          const choose = () => dispatch({ type: "ChooseDamageSource", data: { source: id } });
          const obj = objects[id];
          // A departed source, through an ability on the stack: no card is that object any more.
          if (!obj) {
            return (
              <StackEntryButton key={id} id={id} name={departedNames?.[id]} onChoose={choose} />
            );
          }
          return (
            <motion.button
              key={id}
              className="relative rounded-lg transition hover:shadow-[0_0_16px_rgba(200,200,255,0.3)]"
              initial={{ opacity: 0, y: 60, scale: 0.85 }}
              animate={{ opacity: 0.85, y: 0, scale: 1 }}
              transition={{ delay: 0.1 + index * 0.08, duration: 0.35 }}
              whileHover={{ scale: 1.05, y: -6 }}
              onClick={choose}
              {...hoverProps(id)}
            >
              <CardImage
                {...objectImageProps(obj)}
                size="normal"
                className={CHOICE_CARD_IMAGE_CLASS}
              />
            </motion.button>
          );
        })}
      </ScrollableCardStrip>
    </ChoiceOverlay>
  );
}

// ── Manifest Dread Modal ─────────────────────────────────────────────────

function ManifestDreadModal({ data }: { data: ManifestDreadChoice["data"] }) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();
  const [selected, setSelected] = useState<ObjectId | null>(null);

  const handleConfirm = useCallback(() => {
    if (selected === null) return;
    dispatch({
      type: "SelectCards",
      data: { cards: [selected] },
    });
  }, [dispatch, selected]);

  if (!objects) return null;

  return (
    <ChoiceOverlay
      title={t("cardChoice.manifestDread.title")}
      subtitle={t("cardChoice.manifestDread.subtitle")}
      footer={
        <ConfirmButton
          onClick={handleConfirm}
          disabled={selected === null}
          label={t("cardChoice.manifestDread.label")}
        />
      }
    >
      <ScrollableCardStrip>
        {data.cards.map((id, index) => {
          const obj = objects[id];
          if (!obj) return null;
          const isSelected = selected === id;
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
              onClick={() => setSelected(id)}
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
                    {t("cardChoice.badges.manifest")}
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

// ── Mana Color Choice Modal ────────────────────────────────────────────────

type ChooseManaColor = Extract<WaitingFor, { type: "ChooseManaColor" }>;

const MANA_COLOR_STYLES: Record<ManaType, string> = {
  White:
    "border-yellow-400 bg-yellow-400/20 text-yellow-200 hover:bg-yellow-400/40",
  Blue: "border-blue-400 bg-blue-500/20 text-blue-200 hover:bg-blue-500/40",
  Black: "border-gray-400 bg-gray-700/40 text-gray-200 hover:bg-gray-700/60",
  Red: "border-red-400 bg-red-500/20 text-red-200 hover:bg-red-500/40",
  Green:
    "border-green-400 bg-green-600/20 text-green-200 hover:bg-green-600/40",
  Colorless:
    "border-gray-400 bg-gray-500/20 text-gray-200 hover:bg-gray-500/40",
};

const MANA_COLOR_SELECTED: Record<ManaType, string> = {
  White: "border-yellow-300 bg-yellow-400/50 text-white",
  Blue: "border-blue-300 bg-blue-500/50 text-white",
  Black: "border-gray-300 bg-gray-600/60 text-white",
  Red: "border-red-300 bg-red-500/50 text-white",
  Green: "border-green-300 bg-green-500/50 text-white",
  Colorless: "border-gray-300 bg-gray-500/50 text-white",
};

const MANA_COLOR_SHARDS: Record<ManaType, string> = {
  White: "W",
  Blue: "U",
  Black: "B",
  Red: "R",
  Green: "G",
  Colorless: "C",
};

function ManaColorChoiceModal({ data }: { data: ChooseManaColor["data"] }) {
  // CR 605.3b: Prompt shape is a typed union. `SingleColor` is the legacy
  // one-of-N colors shape (Treasures, City of Brass, Pit of Offerings).
  // `Combination` is the filter-land prompt (pick one complete multi-mana
  // sequence). `AnyCombination` is a per-mana-slot spell/effect choice
  // (Manamorphose). All share this single modal — the engine dispatches a
  // `ManaChoice` whose shape mirrors the prompt.
  if (data.choice.type === "Combination") {
    return <ManaCombinationChoiceModal options={data.choice.data.options} />;
  }
  if (data.choice.type === "AnyCombination") {
    return (
      <ManaAnyCombinationChoiceModal
        count={data.choice.data.count}
        options={data.choice.data.options}
      />
    );
  }
  // CR 605.3a: When the source is a mana ability with identical, choice-free
  // twins (the player's other Treasures, etc.), the engine reports them in
  // `context.batch_siblings`. Offer a quantity stepper so one color choice can
  // bulk-activate up to `siblings + 1` sources. `+ 1` counts the just-tapped
  // source already paid for before this prompt.
  const batchMax =
    data.context.type === "ManaAbility"
      ? (data.context.data.batch_siblings?.length ?? 0) + 1
      : 1;
  return (
    <ManaSingleColorChoiceModal
      options={data.choice.data.options}
      batchMax={batchMax}
    />
  );
}

function PayManaAbilityManaModal({
  data,
}: {
  data: PayManaAbilityMana["data"];
}) {
  const { t } = useTranslation("game");
  return (
    <ManaCombinationChoiceModal
      options={data.options}
      title={t("cardChoice.payManaAbility.title")}
      subtitle={t("cardChoice.payManaAbility.subtitle")}
      actionType="PayManaAbilityMana"
    />
  );
}

function ManaSingleColorChoiceModal({
  options,
  batchMax = 1,
}: {
  options: ManaType[];
  batchMax?: number;
}) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const [selected, setSelected] = useState<ManaType | null>(null);
  // CR 605.3a: how many identical sources to activate with the chosen color.
  const [count, setCount] = useState(1);

  const handleConfirm = useCallback(() => {
    if (selected) {
      dispatch({
        type: "ChooseManaColor",
        data: { choice: { type: "SingleColor", data: selected }, count },
      });
    }
  }, [dispatch, selected, count]);

  const canBatch = batchMax > 1;
  const confirmLabel =
    selected && count > 1
      ? t("cardChoice.manaColor.labelAdd", { count })
      : t("cardChoice.manaColor.labelConfirm");

  return (
    <ChoiceOverlay
      title={t("cardChoice.manaColor.title")}
      subtitle={
        canBatch
          ? t("cardChoice.manaColor.subtitleBatch")
          : t("cardChoice.manaColor.subtitle")
      }
      widthClassName="w-full lg:w-fit"
      maxWidthClassName="max-w-md"
      footer={
        <ConfirmButton
          onClick={handleConfirm}
          disabled={selected === null}
          label={confirmLabel}
        />
      }
    >
      <div className="mx-auto flex w-full flex-wrap items-center justify-center gap-3 px-4 py-4 lg:w-fit sm:gap-5 sm:px-6 sm:py-6">
        {options.map((color, index) => {
          const isSelected = selected === color;
          return (
            <motion.button
              key={color}
              className={`flex h-14 w-14 items-center justify-center rounded-full border-2 transition sm:h-[4.5rem] sm:w-[4.5rem] ${
                isSelected
                  ? MANA_COLOR_SELECTED[color]
                  : MANA_COLOR_STYLES[color]
              }`}
              initial={{ opacity: 0, y: 20, scale: 0.9 }}
              animate={{ opacity: 1, y: 0, scale: 1 }}
              transition={{ delay: 0.05 + index * 0.05, duration: 0.25 }}
              whileHover={{ scale: 1.1 }}
              onClick={() => setSelected(isSelected ? null : color)}
              aria-label={color}
            >
              <ManaSymbol shard={MANA_COLOR_SHARDS[color]} size="lg" />
            </motion.button>
          );
        })}
      </div>
      {canBatch && (
        <div className="mx-auto mb-4 flex w-fit items-center gap-4">
          <span className="text-sm text-white/70">
            {t("cardChoice.manaColor.howMany")}
          </span>
          <div className="flex items-center gap-3">
            <button
              type="button"
              aria-label={t("cardChoice.manaColor.tapFewer")}
              disabled={count <= 1}
              onClick={() => setCount((c) => Math.max(1, c - 1))}
              className="flex h-9 w-9 items-center justify-center rounded-full border border-white/20 text-xl leading-none text-white transition hover:border-white/40 disabled:opacity-30"
            >
              −
            </button>
            <span className="w-8 text-center text-lg font-semibold tabular-nums text-white">
              {count}
            </span>
            <button
              type="button"
              aria-label={t("cardChoice.manaColor.tapMore")}
              disabled={count >= batchMax}
              onClick={() => setCount((c) => Math.min(batchMax, c + 1))}
              className="flex h-9 w-9 items-center justify-center rounded-full border border-white/20 text-xl leading-none text-white transition hover:border-white/40 disabled:opacity-30"
            >
              +
            </button>
            <span className="text-sm text-white/50">/ {batchMax}</span>
          </div>
        </div>
      )}
    </ChoiceOverlay>
  );
}

function ManaAnyCombinationChoiceModal({
  count,
  options,
}: {
  count: number;
  options: ManaType[];
}) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const colorOptions = useMemo(() => Array.from(new Set(options)), [options]);
  const [quantities, setQuantities] = useState<Record<ManaType, number>>(() =>
    Object.fromEntries(colorOptions.map((color) => [color, 0])) as Record<
      ManaType,
      number
    >,
  );
  const selectedCount = Object.values(quantities).reduce(
    (total, quantity) => total + quantity,
    0,
  );

  const adjustQuantity = useCallback(
    (color: ManaType, delta: 1 | -1) => {
      setQuantities((current) => {
        const currentCount = current[color] ?? 0;
        const total = Object.values(current).reduce(
          (sum, quantity) => sum + quantity,
          0,
        );
        if (
          (delta > 0 && total >= count) ||
          (delta < 0 && currentCount === 0)
        ) {
          return current;
        }
        return { ...current, [color]: currentCount + delta };
      });
    },
    [count],
  );

  const handleConfirm = useCallback(() => {
    if (selectedCount === count) {
      dispatch({
        type: "ChooseManaColor",
        data: {
          choice: {
            type: "Combination",
            data: colorOptions.flatMap((color) =>
              Array.from(
                { length: quantities[color] ?? 0 },
                () => color,
              ),
            ),
          },
        },
      });
    }
  }, [colorOptions, count, dispatch, quantities, selectedCount]);

  return (
    <ChoiceOverlay
      title={t("cardChoice.manaCombination.title")}
      subtitle={t("cardChoice.manaCombination.subtitleAny")}
      widthClassName="w-full"
      maxWidthClassName="max-w-md"
      footer={
        <ConfirmButton
          onClick={handleConfirm}
          disabled={selectedCount !== count}
        />
      }
    >
      <div className="mx-auto flex w-full max-w-sm flex-col gap-3 px-4 py-4 sm:px-6 sm:py-6">
        <div className="rounded-xl border border-cyan-300/25 bg-cyan-400/10 px-4 py-3 text-center">
          <span aria-live="polite" className="text-sm font-medium text-cyan-100">
            {t("cardChoice.manaCombination.amount", {
              selected: selectedCount,
              count,
            })}
          </span>
        </div>
        <div className="flex flex-col gap-2">
          {colorOptions.map((color, index) => {
            const quantity = quantities[color] ?? 0;
            return (
              <motion.div
                key={color}
                className="flex items-center justify-between gap-3 rounded-xl border border-white/10 bg-white/5 px-3 py-2"
                initial={{ opacity: 0, y: 10 }}
                animate={{ opacity: 1, y: 0 }}
                transition={{ delay: index * 0.04, duration: 0.2 }}
              >
                <ManaSymbol shard={MANA_COLOR_SHARDS[color]} size="md" />
                <div className="ml-auto flex items-center gap-3">
                  <button
                    type="button"
                    aria-label={t("cardChoice.manaCombination.decrease", {
                      color,
                    })}
                    disabled={quantity === 0}
                    onClick={() => adjustQuantity(color, -1)}
                    className="flex h-11 w-11 items-center justify-center rounded-full border border-white/20 text-xl leading-none text-white transition hover:border-white/40 disabled:opacity-30"
                  >
                    −
                  </button>
                  <output
                    aria-label={t("cardChoice.manaCombination.quantity", {
                      color,
                      count: quantity,
                    })}
                    className="w-8 text-center text-xl font-semibold tabular-nums text-white"
                  >
                    {quantity}
                  </output>
                  <button
                    type="button"
                    aria-label={t("cardChoice.manaCombination.increase", {
                      color,
                    })}
                    disabled={selectedCount === count}
                    onClick={() => adjustQuantity(color, 1)}
                    className="flex h-11 w-11 items-center justify-center rounded-full border border-white/20 text-xl leading-none text-white transition hover:border-white/40 disabled:opacity-30"
                  >
                    +
                  </button>
                </div>
              </motion.div>
            );
          })}
        </div>
      </div>
    </ChoiceOverlay>
  );
}

// CR 605.3b + CR 106.1a: Filter-land combination picker (Shadowmoor/Eventide).
// Renders one button per combination option, each showing the full mana
// sequence with the source pips side-by-side.
function ManaCombinationChoiceModal({
  options,
  title,
  subtitle,
  actionType = "ChooseManaColor",
}: {
  options: ManaType[][];
  title?: string;
  subtitle?: string;
  actionType?: "ChooseManaColor" | "PayManaAbilityMana";
}) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const [selectedIndex, setSelectedIndex] = useState<number | null>(null);

  const handleConfirm = useCallback(() => {
    if (selectedIndex !== null) {
      if (actionType === "PayManaAbilityMana") {
        dispatch({
          type: "PayManaAbilityMana",
          data: { payment: options[selectedIndex] },
        });
      } else {
        dispatch({
          type: "ChooseManaColor",
          data: {
            choice: { type: "Combination", data: options[selectedIndex] },
          },
        });
      }
    }
  }, [actionType, dispatch, options, selectedIndex]);

  return (
    <ChoiceOverlay
      title={title ?? t("cardChoice.manaCombination.title")}
      subtitle={subtitle ?? t("cardChoice.manaCombination.subtitle")}
      widthClassName="w-fit max-w-full"
      maxWidthClassName="max-w-lg"
      footer={
        <ConfirmButton
          onClick={handleConfirm}
          disabled={selectedIndex === null}
        />
      }
    >
      <div className="mx-auto flex w-fit flex-col items-center justify-center gap-3 px-4 py-4 sm:gap-4 sm:px-6 sm:py-6">
        {options.map((combo, index) => {
          const isSelected = selectedIndex === index;
          // Visual tier: when the combination is two of the same color, use
          // that color's styling; otherwise fall back to a neutral panel.
          const uniqueColors = Array.from(new Set(combo));
          const tint: ManaType | null =
            uniqueColors.length === 1 ? uniqueColors[0] : null;
          const tintClass = tint
            ? isSelected
              ? MANA_COLOR_SELECTED[tint]
              : MANA_COLOR_STYLES[tint]
            : isSelected
              ? "border-gray-300 bg-gray-600/50 text-white"
              : "border-gray-500 bg-gray-700/40 text-gray-200 hover:bg-gray-700/60";
          return (
            <motion.button
              key={index}
              className={`flex items-center justify-center gap-2 rounded-xl border-2 px-5 py-3 transition ${tintClass}`}
              initial={{ opacity: 0, y: 20, scale: 0.9 }}
              animate={{ opacity: 1, y: 0, scale: 1 }}
              transition={{ delay: 0.05 + index * 0.05, duration: 0.25 }}
              whileHover={{ scale: 1.03 }}
              onClick={() => setSelectedIndex(isSelected ? null : index)}
            >
              {combo.map((color, pipIndex) => (
                <ManaSymbol
                  key={pipIndex}
                  shard={MANA_COLOR_SHARDS[color]}
                  size="md"
                />
              ))}
            </motion.button>
          );
        })}
      </div>
    </ChoiceOverlay>
  );
}
