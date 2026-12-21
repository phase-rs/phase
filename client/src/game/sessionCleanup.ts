import { abandonPendingDispatches } from "./dispatch.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { useUiStore } from "../stores/uiStore.ts";

/**
 * Drop engine prompt + UI overlay state without disposing the WASM adapter.
 * Used on game-session boundaries (concede, provider unmount/remount) so
 * deferred store resets or async `initGame` cannot leave `ManaPayment`,
 * `pendingAbilityChoice`, or a roll animation bleeding into the next session.
 *
 * Abandoning the dispatch pipeline is part of the boundary, not an errand on the
 * side. `isAnimating` is a module-level mutex shared by local dispatches and
 * inbound remote updates, so a submit promise that never settles holds it for the
 * rest of the page session — the *next* game is then unresponsive from its first
 * click. `abandonPendingDispatches` releases it and resolves the queue.
 *
 * The generation it bumps is also an epoch this clear can lean on — partially.
 * The clear writes the prompt + legal-action fields without advancing
 * `lastCommittedSeq`, so a commit landing afterwards still wins the store's own
 * `seq` gate. `processAction` (via `isDispatchContextCurrent`) and
 * `processRemoteUpdateInner` (via `isCurrentDispatchGeneration`) capture the
 * dispatch generation. `dispatchInteraction` now captures that generation and
 * its bound session, checking both after its submit and snapshot awaits. Those
 * three paths can no longer re-populate the prompts this function just cleared.
 *
 * `restoreGameState` still commits outside the generation gate and can write after
 * this clear. Closing that remaining race requires changing its restore path, not
 * this boundary.
 */
export function clearPromptOverlayState(options: { keepPresentation?: boolean } = {}): void {
  abandonPendingDispatches(options);
  useGameStore.setState({
    waitingFor: null,
    legalActions: [],
    autoPassRecommended: false,
    endContinuousEffectOffers: [],
    manaPaymentShortcutActions: [],
    spellCosts: {},
    legalActionsByObject: {},
    activationBlockReasons: {},
    restoredStackAutomation: null,
  });
  useUiStore.getState().setPendingAbilityChoice(null);
  useUiStore.getState().setEnchantmentsDialogPlayer(null);
  useUiStore.getState().setSchemesDialogOpen(false);
  useUiStore.getState().setAttachmentFanHost(null);
  useUiStore.setState({
    mobileHandGesture: null,
    cardCarrySettleOwners: new Set(),
    cardReturnPreviewOwners: new Set(),
  });
  useUiStore.getState().resetTurnBanner();
  useUiStore.getState().resetDiceRoll();
  useUiStore.getState().resetScryOutcome();
  // The per-game "Manual mana" toggle must never leak into the next game.
  useUiStore.getState().setManualManaOverride(false);
  // The ephemeral hand hide-filter is a per-game focus aid — reset it too.
  useUiStore.getState().setHandFilter("none");
  // Dismiss rather than write the hand zoom's source id: while a zoom is mounted
  // it owns that id and releases it when its exit ends, even if the board stays
  // mounted. Safety net: with no zoom mounted at all (an exit that never
  // completed, a torn-down tree) nothing is left to release it, so a leftover id
  // would hide a same-numbered card in the next game; release it here.
  useUiStore.getState().dismissPreview();
  if (typeof document !== "undefined" && document.querySelector("[data-card-preview]") == null) {
    useUiStore.getState().setHandZoomSourceId(null);
  }
}
