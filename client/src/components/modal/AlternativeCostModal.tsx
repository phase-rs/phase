import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";

import type {
  AlternativeAdditionalCostDescription,
  EmergeSacrificeQuality,
  GameAction,
  ManaCost,
  ResolutionCastCost,
  SerializedAbilityCost,
  WaitingFor,
} from "../../adapter/types.ts";
import { useGameDispatch } from "../../hooks/useGameDispatch.ts";
import { useCanActForWaitingState } from "../../hooks/usePlayerId.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { assertNever } from "../../utils/assertNever.ts";
import { ManaCostSymbols } from "../mana/ManaCostSymbols.tsx";
import { CardTextboxPreview } from "./CardTextboxPreview.tsx";
import { describeAdditionalCost, describeResolutionCastCost } from "./describeAdditionalCost.ts";
import { DialogShell } from "./DialogShell.tsx";

type AlternativeCastChoice = Extract<
  WaitingFor,
  { type: "AlternativeCastChoice" }
>;
type Keyword = AlternativeCastChoice["data"]["keyword"]["type"];
type CancelCastAction = Extract<GameAction, { type: "CancelCast" }>;

interface KeywordCopy {
  eyebrow: string;
  normalLabel: string;
  altLabel: string;
  altSuffix?: string;
  /** True when the card's printed Oracle text is helpful context for the chosen keyword. */
  showOracleText: boolean;
  subtitle: string;
}

// Per-keyword display copy. Driven by the engine-provided `keyword` axis;
// the modal itself is a pure display layer per CLAUDE.md frontend rules.
function keywordCopy(
  keyword: Keyword,
  cardName: string,
  alternativeAdditionalCostDescription: AlternativeAdditionalCostDescription | null,
  t: TFunction<"game">,
): KeywordCopy {
  switch (keyword) {
    case "Warp":
      return {
        eyebrow: t("alternativeCost.warpEyebrow"),
        normalLabel: t("alternativeCost.warpNormalLabel"),
        altLabel: t("alternativeCost.warpAltLabel"),
        altSuffix: t("alternativeCost.warpAltSuffix"),
        showOracleText: false,
        subtitle: t("alternativeCost.warpSubtitle", { name: cardName }),
      };
    case "Evoke":
      return {
        eyebrow: t("alternativeCost.evokeEyebrow"),
        normalLabel: t("alternativeCost.evokeNormalLabel"),
        altLabel: t("alternativeCost.evokeAltLabel"),
        showOracleText: true,
        subtitle: t("alternativeCost.evokeSubtitle", { name: cardName }),
      };
    // CR 702.119a-b: Emerge's required sacrifice quality is supplied by the
    // engine; the modal must not infer it from the typed cost filter.
    case "Emerge":
      return {
        eyebrow: t("alternativeCost.emergeEyebrow"),
        normalLabel: t("alternativeCost.emergeNormalLabel"),
        altLabel: t("alternativeCost.emergeAltLabel"),
        showOracleText: true,
        subtitle: t("alternativeCost.emergeSubtitle", {
          name: cardName,
          sacrifice: alternativeAdditionalCostDescription
            ? describeAdditionalCostDescription(alternativeAdditionalCostDescription, t)
            : t("alternativeCost.emergeFallbackSacrifice"),
        }),
      };
    // CR 702.109a: Dash — like Warp, the rider (haste + end-step return to hand)
    // lives on the keyword itself and doesn't change the spell's printed text.
    case "Dash":
      return {
        eyebrow: t("alternativeCost.dashEyebrow"),
        normalLabel: t("alternativeCost.dashNormalLabel"),
        altLabel: t("alternativeCost.dashAltLabel"),
        altSuffix: t("alternativeCost.dashAltSuffix"),
        showOracleText: false,
        subtitle: t("alternativeCost.dashSubtitle", { name: cardName }),
      };
    case "Overload":
      return {
        eyebrow: t("alternativeCost.overloadEyebrow"),
        normalLabel: t("alternativeCost.overloadNormalLabel"),
        altLabel: t("alternativeCost.overloadAltLabel"),
        showOracleText: true,
        subtitle: t("alternativeCost.overloadSubtitle", { name: cardName }),
      };
    case "Bestow":
      return {
        eyebrow: t("alternativeCost.bestowEyebrow"),
        normalLabel: t("alternativeCost.bestowNormalLabel"),
        altLabel: t("alternativeCost.bestowAltLabel"),
        showOracleText: true,
        subtitle: t("alternativeCost.bestowSubtitle", { name: cardName }),
      };
    case "Awaken":
      return {
        eyebrow: t("alternativeCost.awakenEyebrow"),
        normalLabel: t("alternativeCost.awakenNormalLabel"),
        altLabel: t("alternativeCost.awakenAltLabel"),
        showOracleText: true,
        subtitle: t("alternativeCost.awakenSubtitle", { name: cardName }),
      };
    case "Cleave":
      return {
        eyebrow: t("alternativeCost.cleaveEyebrow"),
        normalLabel: t("alternativeCost.cleaveNormalLabel"),
        altLabel: t("alternativeCost.cleaveAltLabel"),
        showOracleText: true,
        subtitle: t("alternativeCost.cleaveSubtitle", { name: cardName }),
      };
    case "MoreThanMeetsTheEye":
      return {
        eyebrow: t("alternativeCost.mtmteEyebrow"),
        normalLabel: t("alternativeCost.mtmteNormalLabel"),
        altLabel: t("alternativeCost.mtmteAltLabel"),
        showOracleText: true,
        subtitle: t("alternativeCost.mtmteSubtitle", { name: cardName }),
      };
    // CR 702.140a: Mutate — pay the mutate cost to cast as a mutating creature
    // spell targeting a non-Human creature you own.
    case "Mutate":
      return {
        eyebrow: t("alternativeCost.mutateEyebrow"),
        normalLabel: t("alternativeCost.mutateNormalLabel"),
        altLabel: t("alternativeCost.mutateAltLabel"),
        showOracleText: true,
        subtitle: t("alternativeCost.mutateSubtitle", { name: cardName }),
      };
    // CR 702.152a: Blitz — pay the blitz cost; the creature gains haste and
    // "when it dies, draw a card", but is sacrificed at the next end step.
    case "Blitz":
      return {
        eyebrow: t("alternativeCost.blitzEyebrow"),
        normalLabel: t("alternativeCost.blitzNormalLabel"),
        altLabel: t("alternativeCost.blitzAltLabel"),
        showOracleText: true,
        subtitle: t("alternativeCost.blitzSubtitle", { name: cardName }),
      };
    // CR 702.176a: Impending — pay the impending cost; the permanent enters with
    // time counters and isn't a creature until the last one is removed.
    case "Impending":
      return {
        eyebrow: t("alternativeCost.impendingEyebrow"),
        normalLabel: t("alternativeCost.impendingNormalLabel"),
        altLabel: t("alternativeCost.impendingAltLabel"),
        showOracleText: true,
        subtitle: t("alternativeCost.impendingSubtitle", { name: cardName }),
      };
    // CR 719.3b: Prototype — the prototyped spell and the permanent it becomes
    // have the secondary mana cost, power, and toughness, and that cost's colors.
    case "Prototype":
      return {
        eyebrow: t("alternativeCost.prototypeEyebrow"),
        normalLabel: t("alternativeCost.prototypeNormalLabel"),
        altLabel: t("alternativeCost.prototypeAltLabel"),
        showOracleText: true,
        subtitle: t("alternativeCost.prototypeSubtitle", { name: cardName }),
      };
    // CR 702.137a: Spectacle — pay the spectacle cost (legal only if an opponent
    // lost life this turn). A pure cost substitution; the spell resolves normally
    // with no rider, so the printed Oracle text needs no extra context.
    case "Spectacle":
      return {
        eyebrow: t("alternativeCost.spectacleEyebrow"),
        normalLabel: t("alternativeCost.spectacleNormalLabel"),
        altLabel: t("alternativeCost.spectacleAltLabel"),
        showOracleText: false,
        subtitle: t("alternativeCost.spectacleSubtitle", { name: cardName }),
      };
    // CR 702.76a: Prowl — pay the prowl cost if the caster's matching creature
    // dealt combat damage to a player this turn. Pure cost substitution.
    case "Prowl":
      return {
        eyebrow: t("alternativeCost.prowlEyebrow"),
        normalLabel: t("alternativeCost.prowlNormalLabel"),
        altLabel: t("alternativeCost.prowlAltLabel"),
        showOracleText: false,
        subtitle: t("alternativeCost.prowlSubtitle", { name: cardName }),
      };
    // CR 702.37c / CR 702.168a + CR 708.4: Morph/Megamorph/Disguise — cast face
    // down as a blank 2/2 creature spell for a fixed {3}. The card's real Oracle
    // text (including its turn-face-up cost) helps the caster decide, so show it.
    case "FaceDown":
      return {
        eyebrow: t("alternativeCost.faceDownEyebrow"),
        normalLabel: t("alternativeCost.faceDownNormalLabel"),
        altLabel: t("alternativeCost.faceDownAltLabel"),
        altSuffix: t("alternativeCost.faceDownAltSuffix"),
        showOracleText: true,
        subtitle: t("alternativeCost.faceDownSubtitle", { name: cardName }),
      };
    // CR 702.117a: Surge — pay the surge cost if you or a teammate cast another spell this turn.
    case "Surge":
      return {
        eyebrow: t("alternativeCost.surgeEyebrow"),
        normalLabel: t("alternativeCost.surgeNormalLabel"),
        altLabel: t("alternativeCost.surgeAltLabel"),
        showOracleText: true,
        subtitle: t("alternativeCost.surgeSubtitle", { name: cardName }),
      };
  }
  return assertNever(keyword);
}

function describeEmergeSacrificeQuality(
  quality: EmergeSacrificeQuality,
  t: TFunction<"game">,
): string {
  switch (quality.type) {
    case "Artifact":
      return t("alternativeCost.emergeSacrificeQuality.artifact");
    case "Battle":
      return t("alternativeCost.emergeSacrificeQuality.battle");
    case "Card":
      return t("alternativeCost.emergeSacrificeQuality.card");
    case "Creature":
      return t("alternativeCost.emergeSacrificeQuality.creature");
    case "Enchantment":
      return t("alternativeCost.emergeSacrificeQuality.enchantment");
    case "Instant":
      return t("alternativeCost.emergeSacrificeQuality.instant");
    case "Kindred":
      return t("alternativeCost.emergeSacrificeQuality.kindred");
    case "Land":
      return t("alternativeCost.emergeSacrificeQuality.land");
    case "Permanent":
      return t("alternativeCost.emergeSacrificeQuality.permanent");
    case "Planeswalker":
      return t("alternativeCost.emergeSacrificeQuality.planeswalker");
    case "Sorcery":
      return t("alternativeCost.emergeSacrificeQuality.sorcery");
    case "Subtype":
      return t("alternativeCost.emergeSacrificeQuality.subtype", { subtype: quality.data });
  }
}

function describeAdditionalCostDescription(
  description: AlternativeAdditionalCostDescription,
  t: TFunction<"game">,
): string {
  switch (description.type) {
    case "EmergeSacrifice":
      return describeEmergeSacrificeQuality(description.quality, t);
  }
}

/**
 * CR 118.9: Unified prompt for keyword-granted alternative casting costs
 * (Warp custom, Evoke per CR 702.74a, Overload per CR 702.96a, Bestow per
 * CR 702.103a, Cleave per CR 702.148a). All share the same player-decision
 * shape; the engine's `keyword` axis selects display copy only.
 */
export function AlternativeCostModal() {
  const canActForWaitingState = useCanActForWaitingState();
  const waitingFor = useGameStore((s) => s.waitingFor);
  const legalActions = useGameStore((s) => s.legalActions);
  const dispatch = useGameDispatch();

  if (waitingFor?.type !== "AlternativeCastChoice") return null;
  if (!canActForWaitingState) return null;

  const data = waitingFor.data;
  // The engine issues CancelCast only for a choice that can be declined.
  const cancelAction = legalActions.find(
    (action): action is CancelCastAction => action.type === "CancelCast",
  );

  return (
    <AlternativeCostContent
      objectId={data.object_id}
      keyword={data.keyword.type}
      normalCost={data.normal_cost}
      alternativeCost={data.alternative_cost}
      alternativeAdditionalCost={data.alternative_additional_cost}
      alternativeAdditionalCostDescription={data.alternative_additional_cost_description}
      resolutionCost={data.resolution_cost}
      cancelAction={cancelAction}
      dispatch={dispatch}
    />
  );
}

function AlternativeCostContent({
  objectId,
  keyword,
  normalCost,
  alternativeCost,
  alternativeAdditionalCost,
  alternativeAdditionalCostDescription,
  resolutionCost,
  cancelAction,
  dispatch,
}: {
  objectId: number;
  keyword: Keyword;
  normalCost: ManaCost;
  alternativeCost: ManaCost | null;
  alternativeAdditionalCost: SerializedAbilityCost | null;
  alternativeAdditionalCostDescription: AlternativeAdditionalCostDescription | null;
  // CR 118.9 + CR 608.2g: set for a cast made during a resolution. The two mana
  // costs then describe the forms, and this is the effect's payment instruction.
  // The engine works out the total while the spell is cast (CR 601.2f).
  resolutionCost: ResolutionCastCost | undefined;
  cancelAction: CancelCastAction | undefined;
  dispatch: (action: GameAction) => Promise<unknown>;
}) {
  const { t } = useTranslation("game");
  const obj = useGameStore((s) => s.gameState?.objects[objectId]);

  if (!obj) return null;

  const cardName = obj.name;
  const manaCostLabel = resolutionCost && (
    <span className="ml-2 text-xs text-slate-400">
      {t("alternativeCost.resolutionBaseManaCost")}
    </span>
  );
  const paymentInstruction = resolutionCost && (
    <span className="mt-1 block text-xs text-slate-400">
      {describeResolutionCastCost(resolutionCost, t)}
    </span>
  );
  const copy = keywordCopy(keyword, cardName, alternativeAdditionalCostDescription, t);

  return (
    <DialogShell
      eyebrow={copy.eyebrow}
      title={
        resolutionCost
          ? t("cascadeChoice.title", { name: cardName })
          : t("alternativeCost.title")
      }
      subtitle={copy.subtitle}
      previewObjectId={objectId}
      onClose={cancelAction ? () => dispatch(cancelAction) : undefined}
    >
      {copy.showOracleText && (
        <div className="px-3 pt-3 lg:px-5 lg:pt-4">
          <CardTextboxPreview cardName={cardName} ownerPrinting={obj.printing} ownerPrintedRef={obj.printed_ref} />
        </div>
      )}
      <div className="flex flex-col gap-2 px-3 py-3 lg:px-5 lg:py-5">
        <button
          onClick={() =>
            dispatch({
              type: "ChooseAlternativeCast",
              data: { choice: { type: "Normal" } },
            })
          }
          className="rounded-[16px] border border-white/8 bg-white/5 px-4 py-3 text-left transition hover:bg-white/8 hover:ring-1 hover:ring-cyan-400/30"
        >
          <span className="font-semibold text-white">{copy.normalLabel}</span>
          {manaCostLabel}
          <span className="ml-2">
            <ManaCostSymbols cost={normalCost} />
          </span>
          {paymentInstruction}
        </button>
        <button
          onClick={() =>
            dispatch({
              type: "ChooseAlternativeCast",
              data: { choice: { type: "Alternative" } },
            })
          }
          className="rounded-[16px] border border-white/8 bg-white/5 px-4 py-3 text-left transition hover:bg-white/8 hover:ring-1 hover:ring-emerald-400/30"
        >
          <span className="font-semibold text-white">{copy.altLabel}</span>
          {alternativeCost && (
            <>
              {manaCostLabel}
              <span className="ml-2">
                <ManaCostSymbols cost={alternativeCost} />
              </span>
            </>
          )}
          {alternativeAdditionalCost && (
            <span className="ml-2 text-xs text-slate-300">
              {alternativeAdditionalCostDescription
                ? describeAdditionalCostDescription(alternativeAdditionalCostDescription, t)
                : describeAdditionalCost(alternativeAdditionalCost, t)}
            </span>
          )}
          {copy.altSuffix && (
            <span className="ml-1 text-xs text-slate-400">
              {copy.altSuffix}
            </span>
          )}
          {paymentInstruction}
        </button>
        {resolutionCost && (
          <p className="px-1 text-xs text-slate-400">
            {t("alternativeCost.resolutionTotalNote")}
          </p>
        )}
      </div>
    </DialogShell>
  );
}
