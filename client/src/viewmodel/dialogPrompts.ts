import type { GameObject, ObjectId, WaitingFor } from "../adapter/types.ts";
import { getBoardChoiceView } from "./gameStateView.ts";

// Which prompts are dialogs in `DialogHost`, shared with the dispatch queue.

// Variants that render no centered dialog: board-level interactions and pre-game
// flows render inline on the board. Combat damage assignment is deliberately
// absent, since it renders a centered modal. A centered modal listed here would
// leave `DialogHost` un-anchored and paint below the board.
const NON_DIALOG_WAITING_FOR_TYPES: ReadonlySet<WaitingFor["type"]> = new Set<WaitingFor["type"]>([
  "Priority",
  "DeclareAttackers",
  "DeclareBlockers",
  "MulliganDecision",
  "OpeningHandBottomCards",
  "BetweenGamesSideboard",
  "BetweenGamesChoosePlayDraw",
  "ChooseStartingPlayer",
  "GameOver",
  // Eye to Eye / Mouth to Mouth render their own full-screen ContestOverlay.
  "PhysicalContest",
]);

// `WaitingFor` variants whose UI deliberately uses `pointer-events: none` so
// the player can click cards on the battlefield to pick targets. The host
// MUST stay out of the way for these — wrapping them in a viewport-sized
// `fixed inset-0` host would intercept clicks before they reach the board.
// These dialogs also don't surface a peek button (the overlay is already
// translucent and click-through), so peek isn't relevant for them.
//
// Exported so `GamePage` can use the same predicate to gate `<TargetingOverlay />`
// (single source of truth — adding a new click-through WaitingFor only needs
// editing one place, and the typed set forces compile-time validity).
export const CLICK_THROUGH_WAITING_FOR_TYPES: ReadonlySet<WaitingFor["type"]> = new Set<WaitingFor["type"]>([
  "TargetSelection",
  "TriggerTargetSelection",
  "CopyTargetChoice",
  "CopyRetarget",
  "ExploreChoice",
  "PopulateChoice",
  "ReturnAsAuraTarget",
  "EquipTarget",
  "ChooseTokenHost",
  "UntapChoice",
  "ChooseUntapSubset",
  "ChooseObjectsSelection",
  // CR 509.4: choose which attacker a token entering blocking blocks — a board
  // pick answered with `ChooseTarget`, so clicks must reach the battlefield.
  "EntryBlockingAttackerChoice",
]);

// CR 118.3 + CR 605.3b: a `PayCost` prompt is click-through only for the
// TapCreatures kind (the player taps creatures on the battlefield). All other
// cost kinds surface a modal in `CardChoiceModal` and must stay host-wrapped.
export function isClickThroughWaitingFor(
  waitingFor: WaitingFor | null | undefined,
  objects?: Record<ObjectId, GameObject | undefined>,
): boolean {
  if (!waitingFor) return false;
  // CR 115.7: only a one-target retarget uses the board-picker. An `All`
  // retarget renders RetargetChoiceModal, whose card choices and confirmation
  // button need the host to retain pointer events.
  if (waitingFor.type === "RetargetChoice") {
    return waitingFor.data.scope.type === "Single";
  }
  // CR 601.2c + CR 115.1: a copy announcement's announcing-opponent election
  // is a modal choice, not a board pick.
  if (waitingFor.type === "CopyRetarget" && waitingFor.data.announcer_election) {
    return false;
  }
  // CR 608.2d: only a single-pick object selection is a board pick; a
  // multi-pick selection renders ProliferateModal, whose toggles and Confirm
  // need the host's pointer events.
  if (waitingFor.type === "ChooseObjectsSelection" && waitingFor.data.max !== 1) return false;
  if (CLICK_THROUGH_WAITING_FOR_TYPES.has(waitingFor.type)) return true;
  return getBoardChoiceView(waitingFor, objects) != null;
}

export function isDialogVisibleFor(waitingFor: WaitingFor | null | undefined): boolean {
  if (!waitingFor) return false;
  return !NON_DIALOG_WAITING_FOR_TYPES.has(waitingFor.type);
}

export function isClickThroughDialog(
  waitingFor: WaitingFor | null | undefined,
  objects?: Record<ObjectId, GameObject | undefined>,
): boolean {
  if (!waitingFor) return false;
  if (isClickThroughWaitingFor(waitingFor, objects)) return true;
  // Any `ManaPayment` panel is click-through. The host still anchors the panel
  // at `fixed inset-0 z-40` (so it can't be trapped beneath the board), but
  // click-through marks it `pointer-events: none` so board taps reach the
  // battlefield — the panel's own controls re-enable events.
  //
  // Manual payment of plain/hybrid mana DOES need board interaction: the player
  // taps their own lands and clicks mana-pool pips behind the panel to pay. (In
  // auto mode an unambiguous cast finalizes before any panel is shown, so a
  // `ManaPayment` WaitingFor only ever reaches the UI when board taps are live.)
  // Convoke/improvise (CR 702.51a / CR 702.126a), which additionally tap
  // creatures/artifacts, are a subset of this same click-through behavior.
  return waitingFor.type === "ManaPayment" || waitingFor.type === "ManaAbilityManaPayment";
}

/** True for a prompt the host shows as a dialog the player answers. */
export function isHostDialogPrompt(
  waitingFor: WaitingFor,
  objects?: Record<ObjectId, GameObject | undefined>,
): boolean {
  return isDialogVisibleFor(waitingFor) && !isClickThroughDialog(waitingFor, objects);
}
