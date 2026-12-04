import { memo, useMemo } from "react";
import { useTranslation } from "react-i18next";

import type { PlayerId } from "../../adapter/types.ts";
import { type MultiplayerBoardLayout, usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { useCanActForWaitingState, usePerspectivePlayerId, usePlayerId } from "../../hooks/usePlayerId.ts";
import { sortCreaturesForBlockers } from "../../viewmodel/blockerSorting.ts";
import { deriveActivationAffordances } from "../../viewmodel/cardActionChoice.ts";
import {
  buildPlayerBattlefieldView,
  getBoardChoiceView,
  getBoardOpponentIds,
  getBattlefieldSacrificeChoice,
  getWaitingForObjectChoiceIds,
  getSeatCount,
  isSplitBoardActive,
  isOneOnOne,
  resolveFocusedOpponent,
} from "../../viewmodel/gameStateView.ts";
import { useStateDisplay } from "../../hooks/useStateDisplay.ts";
import { StateLight } from "../state/StateLight.tsx";
import { BoardInteractionContext } from "./BoardInteractionContext.tsx";
import { ArchenemyPanel } from "./ArchenemyPanel.tsx";
import { CombatLine } from "./CombatLine.tsx";
import { OpponentSeatPane } from "./OpponentSeatPane.tsx";
import { PlayerArea } from "./PlayerArea.tsx";
import { PlanechasePanel } from "./PlanechasePanel.tsx";
import { DraggableWidget } from "../flexlayout/DraggableWidget.tsx";

interface GameBoardProps {
  effectiveMultiplayerBoardLayout: MultiplayerBoardLayout;
  oppHud?: React.ReactNode;
  playerHud?: React.ReactNode;
  onKickPlayer?: (playerId: PlayerId) => void;
  onViewZone?: (
    zone: "graveyard" | "exile" | "library",
    playerId: PlayerId,
    launcher: HTMLButtonElement,
  ) => void;
}

export const GameBoard = memo(function GameBoard({
  effectiveMultiplayerBoardLayout,
  oppHud,
  playerHud,
  onKickPlayer,
  onViewZone = () => {},
}: GameBoardProps) {
  const { t } = useTranslation("game");
  const gameState = useGameStore((s) => s.gameState);
  const waitingFor = useGameStore((s) => s.waitingFor);
  const stateDisplay = useStateDisplay();
  const legalActionsByObject = useGameStore((s) => s.legalActionsByObject);
  const showOwnerPrintings = usePreferencesStore((s) => s.showOwnerPrintings);
  const blockerAssignments = useUiStore((s) => s.blockerAssignments);
  const localPlayerId = usePlayerId();
  const myId = usePerspectivePlayerId();
  const canActForWaitingState = useCanActForWaitingState();

  // Track which opponent is focused (expanded) in multiplayer
  const focusedOpponent = useUiStore((s) => s.focusedOpponent) as PlayerId | null;

  const opponents = useMemo(() => {
    return getBoardOpponentIds(gameState, myId);
  }, [gameState, myId]);

  const focusedId = resolveFocusedOpponent(focusedOpponent, opponents);
  const playerBattlefieldView = useMemo(
    () => buildPlayerBattlefieldView(gameState, myId, showOwnerPrintings),
    [gameState, myId, showOwnerPrintings],
  );
  const focusedBattlefieldView = useMemo(
    () => (focusedId == null ? null : buildPlayerBattlefieldView(gameState, focusedId, showOwnerPrintings)),
    [gameState, focusedId, showOwnerPrintings],
  );
  const opponentBattlefieldViews = useMemo(() => {
    return new Map(
      opponents.map((opponentId) => [
        opponentId,
        buildPlayerBattlefieldView(gameState, opponentId, showOwnerPrintings),
      ]),
    );
  }, [gameState, opponents, showOwnerPrintings]);
  const splitBoardActive = isSplitBoardActive(effectiveMultiplayerBoardLayout, getSeatCount(gameState));

  const sortedPlayerCreatures = useMemo(() => {
    if (splitBoardActive || !focusedBattlefieldView) return undefined;
    return sortCreaturesForBlockers(
      playerBattlefieldView.creatures,
      focusedBattlefieldView.creatures,
      blockerAssignments,
    );
  }, [splitBoardActive, playerBattlefieldView, focusedBattlefieldView, blockerAssignments]);

  const boardInteractionState = useMemo(() => {
    // THE single authority (viewmodel/cardActionChoice.ts). Computed BEFORE the
    // `!gameState?.objects` early return so both returns spread the same value and
    // no local shadow can exist: deleting the locals makes a stale shorthand key a
    // compile error (TS18004) instead of a silent board-wide regression.
    const affordances = deriveActivationAffordances(
      waitingFor,
      canActForWaitingState,
      legalActionsByObject,
      gameState?.objects,
    );
    const validTargetObjectIds = new Set<number>();
    const validAttackerIds = new Set<number>();
    const blockableAttackerIds = new Set<number>();
    const boardChoiceObjectIds = new Set<number>();
    const selectableSacrificeObjectIds = new Set<number>();
    const selectableManaCostCreatureIds = new Set<number>();
    const undoableTapObjectIds = new Set<number>();
    const committedAttackerIds = new Set<number>();
    const incomingAttackerCounts = new Map<number, number>();

    if (gameState?.combat?.attackers) {
      for (const attacker of gameState.combat.attackers) {
        committedAttackerIds.add(attacker.object_id);
        // Accumulate incoming-attack counts for permanent targets (Planeswalker,
        // Battle). Player targets are handled via HUD `underAttack` treatment.
        const t = attacker.attack_target;
        if (t.type === "Planeswalker" || t.type === "Battle") {
          incomingAttackerCounts.set(t.data, (incomingAttackerCounts.get(t.data) ?? 0) + 1);
        }
      }
    }

    // The undo (UntapLandForMana) is legal only in the three WaitingFor states
    // whose `apply` match arms accept it: Priority (engine.rs:1345), ManaPayment
    // (engine.rs:2705 — un-tap a land mid-cost-payment to change the mana mix),
    // and UnlessPayment (engine.rs:2359 — same, during a "pay unless" choice).
    // Note UnlessPaymentChooseCost is NOT accepted, so it stays excluded. When a
    // mana ability instead pauses mid-resolution for a mandatory choice (e.g.
    // ChooseManaColor for an AnyOneColor land), the source is already in
    // `lands_tapped_for_mana` but the engine is in none of those states —
    // surfacing the undo affordance there produces a rejected dispatch when the
    // tapped land is clicked. Gate the affordance on these states so it matches
    // engine legality exactly.
    const undoLegal =
      waitingFor?.type === "Priority"
      || waitingFor?.type === "ManaPayment"
      || waitingFor?.type === "UnlessPayment";
    if (undoLegal && gameState?.lands_tapped_for_mana?.[localPlayerId]) {
      for (const objectId of gameState.lands_tapped_for_mana[localPlayerId]) {
        undoableTapObjectIds.add(objectId);
      }
    }

    if (waitingFor?.type === "DeclareAttackers") {
      for (const objectId of waitingFor.data.valid_attacker_ids ?? []) {
        validAttackerIds.add(objectId);
      }
    }

    // CR 509.1a: combat.rs::get_valid_block_targets_for_player keeps only
    // attackers this defender's blockers may legally block, so the union of
    // every value here is already seat-scoped — an attacker aimed at another
    // opponent never appears in this player's own DeclareBlockers prompt.
    if (waitingFor?.type === "DeclareBlockers") {
      for (const attackerIds of Object.values(waitingFor.data.valid_block_targets)) {
        for (const objectId of attackerIds) {
          blockableAttackerIds.add(objectId);
        }
      }
    }

    for (const objectId of getWaitingForObjectChoiceIds(waitingFor)) {
      validTargetObjectIds.add(objectId);
    }

    const sacrificeChoice = getBattlefieldSacrificeChoice(waitingFor);
    if (sacrificeChoice && canActForWaitingState) {
      for (const objectId of sacrificeChoice.objectIds) {
        selectableSacrificeObjectIds.add(objectId);
      }
    }

    const boardChoice = getBoardChoiceView(waitingFor, gameState?.objects, gameState?.allows_cancel_cast);
    if (boardChoice && canActForWaitingState) {
      for (const objectId of boardChoice.objectIds) {
        boardChoiceObjectIds.add(objectId);
      }
    }

    if (waitingFor?.type === "EquipTarget") {
      for (const objectId of waitingFor.data.valid_targets) {
        validTargetObjectIds.add(objectId);
      }
    }

    if (waitingFor?.type === "PayCost" && waitingFor.data.kind.type === "TapCreatures") {
      for (const objectId of waitingFor.data.choices) {
        selectableManaCostCreatureIds.add(objectId);
      }
    }

    if (!gameState?.objects) {
      return {
        ...affordances,
        blockableAttackerIds,
        boardChoiceObjectIds,
        committedAttackerIds,
        incomingAttackerCounts,
        selectableSacrificeObjectIds,
        selectableManaCostCreatureIds,
        undoableTapObjectIds,
        validAttackerIds,
        validTargetObjectIds,
      };
    }

    return {
      ...affordances,
      blockableAttackerIds,
      boardChoiceObjectIds,
      committedAttackerIds,
      incomingAttackerCounts,
      selectableSacrificeObjectIds,
      selectableManaCostCreatureIds,
      undoableTapObjectIds,
      validAttackerIds,
      validTargetObjectIds,
    };
  }, [canActForWaitingState, gameState, legalActionsByObject, localPlayerId, waitingFor]);

  if (!gameState) {
    return (
      <div className="flex flex-1 items-center justify-center">
        <span className="text-gray-500">{t("board.waitingForGame")}</span>
      </div>
    );
  }

  // 1v1 layout is a property of the game's seat count, not of how many
  // opponents are currently alive — eliminations would otherwise flip a
  // 3+ player game into the 1v1 inline-pill layout and cram the multi-tab
  // OpponentHud rail into PlayerArea's small `hud` slot.
  const is1v1 = isOneOnOne(gameState);

  return (
    <BoardInteractionContext.Provider value={boardInteractionState}>
      <div className="relative flex min-h-0 min-w-0 flex-1 flex-col">
        {/* The table wash shows who the game is waiting on. It is decoration
            only, and an ordinary priority window waits for the shared pause. */}
        <div aria-hidden className="pointer-events-none absolute inset-0 z-0 overflow-hidden">
          <StateLight
            act={stateDisplay.act}
            side={stateDisplay.light.side}
            tone={stateDisplay.priorityPauseLit && stateDisplay.act !== "none" ? stateDisplay.light.tone : null}
          />
        </div>
        <PlanechasePanel />
        <ArchenemyPanel />
        {/* Opponent area */}
        {is1v1 ? (
          opponents[0] != null ? (
            <PlayerArea
              battlefieldView={focusedBattlefieldView ?? undefined}
              playerId={opponents[0]}
              mode="focused"
              hud={oppHud}
            />
          ) : (
            // 1v1 game where the sole opponent has been eliminated. The
            // GameOver modal mounts on the same state, but renders one
            // tick later; guard so we don't index `gameState.players`
            // with `undefined` in the interim.
            <div className="flex flex-1 items-center justify-center" />
          )
        ) : splitBoardActive ? (
          <div className="flex min-h-0 basis-[60%] flex-col overflow-visible pt-[var(--game-split-safe-top,0px)]">
            {opponents.length > 0 ? (
              <div
                className="grid min-h-0 min-w-0 flex-1 items-stretch gap-1 overflow-visible px-1"
                style={{ gridTemplateColumns: `repeat(${opponents.length}, minmax(0, 1fr))` }}
              >
                {opponents.map((opponentId) => (
                  <OpponentSeatPane
                    key={opponentId}
                    playerId={opponentId}
                    battlefieldView={
                      opponentBattlefieldViews.get(opponentId)
                      ?? buildPlayerBattlefieldView(gameState, opponentId, showOwnerPrintings)
                    }
                    onKickPlayer={onKickPlayer}
                    onViewZone={onViewZone}
                  />
                ))}
              </div>
            ) : (
              <div className="flex flex-1 items-center justify-center">
                <span className="text-xs text-gray-600">{t("board.clickOpponent")}</span>
              </div>
            )}
          </div>
        ) : (
          <div className="flex min-h-0 flex-1 flex-col">
            {/* Keep opponent controls above overflowing command-zone cards.
                The multiplayer opponent HUD is the table-size-keyed widget —
                repositioning it stores under the "multiplayer" slot, distinct
                from the 1v1 opponent HUD (wired in PlayerArea). */}
            <DraggableWidget
              target={{ kind: "opponentHud", tableSize: "multiplayer" }}
              flexZone="opponentHud"
              className="relative z-40 shrink-0"
            >
              {oppHud}
            </DraggableWidget>
            {focusedId != null ? (
              <PlayerArea
                battlefieldView={focusedBattlefieldView ?? undefined}
                playerId={focusedId}
                mode="focused"
              />
            ) : (
              <div className="flex flex-1 items-center justify-center">
                <span className="text-xs text-gray-600">{t("board.clickOpponent")}</span>
              </div>
            )}
          </div>
        )}

        <CombatLine />

        <PlayerArea
          battlefieldView={playerBattlefieldView}
          playerId={myId}
          mode="full"
          creatureOverride={sortedPlayerCreatures}
          hud={playerHud}
        />
      </div>
    </BoardInteractionContext.Provider>
  );
});
