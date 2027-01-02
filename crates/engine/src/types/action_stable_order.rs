// @generated-style: maintained by action enum structure; update when GameAction grows.
//
// Issue #4878: allocation-free total order for deterministic AI / legal-action
// sorting. Ordinary generated payloads derive `Ord`, so their
// comparison reduces to `cmp_val` (a thin `Ord::cmp` wrapper) chained with
// `then_with`. Cold replacement-preference actions compare opaque selectors via
// `cmp_val`. `GameAction::Debug` also has a payload (`DebugAction`) that
// transitively contains non-`Ord` types (`Keyword`,
// `TokenCharacteristics`); it is a cold path (debug actions are never in
// `legal_actions()`) handled by the exhaustive `cmp_debug_action`. No `Debug`
// string formatting is used for ordering.
use std::cmp::Ordering;

use super::ability::LibraryPosition;
use super::actions::{
    DebugAction, DebugTokenRequest, GameAction, GameActionKind, SectorAssignment,
};
use super::sector::Sector;

/// Total order over `GameAction`, allocation-free for generated gameplay actions:
/// variant discriminant first
/// (`GameActionKind`, declaration order), then payload fields.
pub fn cmp_game_actions(a: &GameAction, b: &GameAction) -> Ordering {
    GameActionKind::from(a)
        .cmp(&GameActionKind::from(b))
        .then_with(|| cmp_payload(a, b))
}

/// Thin `Ord::cmp` wrapper. Works uniformly for scalars, `Option<T>`, `Vec<T>`,
/// and tuples because each such type is `Ord` when its elements are.
fn cmp_val<T: Ord>(a: &T, b: &T) -> Ordering {
    a.cmp(b)
}

/// CR 704.5u: `Sector` deliberately has no `Ord` (declaration order is not a
/// rules order), so rank designations locally for stable action sorting.
fn sector_rank(sector: Sector) -> u8 {
    match sector {
        Sector::Alpha => 0,
        Sector::Beta => 1,
        Sector::Gamma => 2,
    }
}

/// CR 704.5u: lexicographic order over sector-assignment submissions by
/// (creature, sector-rank), then length — the `Vec` order `cmp_val` would
/// give if `Sector` were `Ord`.
fn cmp_assign_sectors(a: &[SectorAssignment], b: &[SectorAssignment]) -> Ordering {
    for (x, y) in a.iter().zip(b.iter()) {
        let ord = cmp_val(&x.creature, &y.creature)
            .then_with(|| cmp_val(&sector_rank(x.sector), &sector_rank(y.sector)));
        if ord != Ordering::Equal {
            return ord;
        }
    }
    cmp_val(&a.len(), &b.len())
}

/// Compares payloads of two actions with the same discriminant. The outer match
/// on `a` is exhaustive over `GameAction` — a new variant is a compile error
/// until its payload comparison is wired. Mismatched variants `unreachable!`.
/// `cmp_game_actions` only calls this after discriminants compared `Equal`.
fn cmp_payload(a: &GameAction, b: &GameAction) -> Ordering {
    match a {
        GameAction::PassPriority => {
            let GameAction::PassPriority = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            Ordering::Equal
        }
        GameAction::ChooseMeldPair {
            source_id: a0,
            partner_id: a1,
        } => {
            let GameAction::ChooseMeldPair {
                source_id: b0,
                partner_id: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::ChooseEntryAttackTarget { target: a0 } => {
            let GameAction::ChooseEntryAttackTarget { target: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::PlayLand {
            object_id: a0,
            card_id: a1,
        } => {
            let GameAction::PlayLand {
                object_id: b0,
                card_id: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::CastSpell {
            object_id: a0,
            card_id: a1,
            targets: a2,
            payment_mode: a3,
        } => {
            let GameAction::CastSpell {
                object_id: b0,
                card_id: b1,
                targets: b2,
                payment_mode: b3,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
                .then_with(|| cmp_val(a1, b1))
                .then_with(|| cmp_val(a2, b2))
                .then_with(|| cmp_val(a3, b3))
        }
        GameAction::Foretell {
            object_id: a0,
            card_id: a1,
        } => {
            let GameAction::Foretell {
                object_id: b0,
                card_id: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::ActivateAbility {
            source_id: a0,
            ability_index: a1,
            payment_mode: a2,
        } => {
            let GameAction::ActivateAbility {
                source_id: b0,
                ability_index: b1,
                payment_mode: b2,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
                .then_with(|| cmp_val(a1, b1))
                .then_with(|| cmp_val(a2, b2))
        }
        GameAction::DeclareAttackers {
            attacks: a0,
            bands: a1,
        } => {
            let GameAction::DeclareAttackers {
                attacks: b0,
                bands: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::DeclareBlockers { assignments: a0 } => {
            let GameAction::DeclareBlockers { assignments: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseUntap {
            object_id: a0,
            untap: a1,
        } => {
            let GameAction::ChooseUntap {
                object_id: b0,
                untap: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::ChooseExert { exert: a0 } => {
            let GameAction::ChooseExert { exert: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseEnlist { target: a0 } => {
            let GameAction::ChooseEnlist { target: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::ChooseClashOpponent { opponent: a0 } => {
            let GameAction::ChooseClashOpponent { opponent: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::ChooseZoneOpponentChooser { opponent: a0 } => {
            let GameAction::ChooseZoneOpponentChooser { opponent: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChoosePileOpponent { opponent: a0 } => {
            let GameAction::ChoosePileOpponent { opponent: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseAnnouncingOpponent { opponent: a0 } => {
            let GameAction::ChooseAnnouncingOpponent { opponent: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseGiftRecipient { opponent: a0 } => {
            let GameAction::ChooseGiftRecipient { opponent: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseAssistPlayer { player: a0 } => {
            let GameAction::ChooseAssistPlayer { player: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::CommitAssistPayment { generic: a0 } => {
            let GameAction::CommitAssistPayment { generic: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::MulliganDecision { choice: a0 } => {
            let GameAction::MulliganDecision { choice: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ReorderHand { order: a0 } => {
            let GameAction::ReorderHand { order: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::TapLandForMana {
            selection: a0,
            payment_mode: a1,
        } => {
            let GameAction::TapLandForMana {
                selection: b0,
                payment_mode: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            a0.cmp_stable(b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::ActivateManaSource { selection: a0 } => {
            let GameAction::ActivateManaSource { selection: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            a0.cmp_stable(b0)
        }
        GameAction::BackToManaPayment => {
            let GameAction::BackToManaPayment = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            Ordering::Equal
        }
        GameAction::UntapLandForMana { object_id: a0 } => {
            let GameAction::UntapLandForMana { object_id: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::SpendPoolMana { pip_id: a0 } => {
            let GameAction::SpendPoolMana { pip_id: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::UnspendPoolMana { pip_id: a0 } => {
            let GameAction::UnspendPoolMana { pip_id: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::ArrangeLibraryTop { arrangements: a0 } => {
            let GameAction::ArrangeLibraryTop { arrangements: b0 } = b else {
                unreachable!()
            };
            a0.cmp(b0)
        }
        GameAction::SelectCards { cards: a0 } => {
            let GameAction::SelectCards { cards: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseRemoveCounterCostDistribution { distribution: a0 } => {
            let GameAction::ChooseRemoveCounterCostDistribution { distribution: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::SelectCoinFlips { keep_indices: a0 } => {
            let GameAction::SelectCoinFlips { keep_indices: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::SelectDieRolls {
            ignore_indices: a0, ..
        } => {
            let GameAction::SelectDieRolls {
                ignore_indices: b0, ..
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseOutsideGameCards { selections: a0 } => {
            let GameAction::ChooseOutsideGameCards { selections: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::SelectTargets { targets: a0 } => {
            let GameAction::SelectTargets { targets: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::ChooseTarget { target: a0 } => {
            let GameAction::ChooseTarget { target: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::ChooseReplacementAndRemember { choice: a0 } => {
            let GameAction::ChooseReplacementAndRemember { choice: b0 } = b else {
                unreachable!("same variant")
            };
            cmp_val(a0, b0)
        }
        GameAction::SetReplacementAutoChoice { selector: a0 } => {
            let GameAction::SetReplacementAutoChoice { selector: b0 } = b else {
                unreachable!("same variant")
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseReplacement { index: a0 } => {
            let GameAction::ChooseReplacement { index: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseEntryController { opponent: a0 } => {
            let GameAction::ChooseEntryController { opponent: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::OrderTriggers { order: a0 } => {
            let GameAction::OrderTriggers { order: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::OrderCostReductions {
            order: a0,
            hybrid_announcement: a1,
        } => {
            let GameAction::OrderCostReductions {
                order: b0,
                hybrid_announcement: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
            }
        }
        GameAction::CancelCast => {
            let GameAction::CancelCast = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            Ordering::Equal
        }
        GameAction::Equip {
            equipment_id: a0,
            target_id: a1,
        } => {
            let GameAction::Equip {
                equipment_id: b0,
                target_id: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::CrewVehicle {
            vehicle_id: a0,
            creature_ids: a1,
        } => {
            let GameAction::CrewVehicle {
                vehicle_id: b0,
                creature_ids: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::ActivateStation {
            spacecraft_id: a0,
            creature_id: a1,
        } => {
            let GameAction::ActivateStation {
                spacecraft_id: b0,
                creature_id: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::SaddleMount {
            mount_id: a0,
            creature_ids: a1,
        } => {
            let GameAction::SaddleMount {
                mount_id: b0,
                creature_ids: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::Transform { object_id: a0 } => {
            let GameAction::Transform { object_id: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::PlayFaceDown {
            object_id: a0,
            card_id: a1,
        } => {
            let GameAction::PlayFaceDown {
                object_id: b0,
                card_id: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::TurnFaceUp {
            object_id: a0,
            x: a1,
        } => {
            let GameAction::TurnFaceUp {
                object_id: b0,
                x: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::SubmitSideboard {
            main: a0,
            sideboard: a1,
        } => {
            let GameAction::SubmitSideboard {
                main: b0,
                sideboard: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::ChoosePlayDraw { play_first: a0 } => {
            let GameAction::ChoosePlayDraw { play_first: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseStartingPlayer { player: a0 } => {
            let GameAction::ChooseStartingPlayer { player: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseDrawStepPlayer { player: a0 } => {
            let GameAction::ChooseDrawStepPlayer { player: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::SubmitBid { amount: a0 } => {
            let GameAction::SubmitBid { amount: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseOption { choice: a0 } => {
            let GameAction::ChooseOption { choice: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::SubmitVoteCandidate {
            candidate_index: a0,
        } => {
            let GameAction::SubmitVoteCandidate {
                candidate_index: b0,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::SubmitSpellbookDraft { card: a0 } => {
            let GameAction::SubmitSpellbookDraft { card: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::SubmitPilePartition { pile_a: a0 } => {
            let GameAction::SubmitPilePartition { pile_a: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChoosePile { pile: a0 } => {
            let GameAction::ChoosePile { pile: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::ChooseBranch { index: a0 } => {
            let GameAction::ChooseBranch { index: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::SubmitLifeRedistribution { option_index: a0 } => {
            let GameAction::SubmitLifeRedistribution { option_index: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseDamageSource { source: a0 } => {
            let GameAction::ChooseDamageSource { source: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::SelectModes { indices: a0 } => {
            let GameAction::SelectModes { indices: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::DecideOptionalCost { index: a0 } => {
            let GameAction::DecideOptionalCost { index: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseAdventureFace { creature: a0 } => {
            let GameAction::ChooseAdventureFace { creature: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseModalFace { back_face: a0 } => {
            let GameAction::ChooseModalFace { back_face: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseAlternativeCast { choice: a0 } => {
            let GameAction::ChooseAlternativeCast { choice: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseCastingVariant { index: a0 } => {
            let GameAction::ChooseCastingVariant { index: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::KeepAllCopyTargets => {
            let GameAction::KeepAllCopyTargets = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            Ordering::Equal
        }
        GameAction::ChoosePermanentTypeSlot { slot: a0 } => {
            let GameAction::ChoosePermanentTypeSlot { slot: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ActivateNinjutsu {
            ninjutsu_object_id: a0,
            creature_to_return: a1,
        } => {
            let GameAction::ActivateNinjutsu {
                ninjutsu_object_id: b0,
                creature_to_return: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::CastSpellAsSneak {
            hand_object: a0,
            card_id: a1,
            creature_to_return: a2,
            payment_mode: a3,
        } => {
            let GameAction::CastSpellAsSneak {
                hand_object: b0,
                card_id: b1,
                creature_to_return: b2,
                payment_mode: b3,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
                .then_with(|| cmp_val(a1, b1))
                .then_with(|| cmp_val(a2, b2))
                .then_with(|| cmp_val(a3, b3))
        }
        GameAction::CastSpellAsWebSlinging {
            hand_object: a0,
            card_id: a1,
            creature_to_return: a2,
            payment_mode: a3,
        } => {
            let GameAction::CastSpellAsWebSlinging {
                hand_object: b0,
                card_id: b1,
                creature_to_return: b2,
                payment_mode: b3,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
                .then_with(|| cmp_val(a1, b1))
                .then_with(|| cmp_val(a2, b2))
                .then_with(|| cmp_val(a3, b3))
        }
        GameAction::CastSpellForFree {
            object_id: a0,
            card_id: a1,
            source_id: a2,
            payment_mode: a3,
        } => {
            let GameAction::CastSpellForFree {
                object_id: b0,
                card_id: b1,
                source_id: b2,
                payment_mode: b3,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
                .then_with(|| cmp_val(a1, b1))
                .then_with(|| cmp_val(a2, b2))
                .then_with(|| cmp_val(a3, b3))
        }
        GameAction::CastSpellAsMiracle {
            object_id: a0,
            card_id: a1,
            payment_mode: a2,
        } => {
            let GameAction::CastSpellAsMiracle {
                object_id: b0,
                card_id: b1,
                payment_mode: b2,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
                .then_with(|| cmp_val(a1, b1))
                .then_with(|| cmp_val(a2, b2))
        }
        GameAction::CastSpellAsMadness {
            object_id: a0,
            card_id: a1,
            payment_mode: a2,
        } => {
            let GameAction::CastSpellAsMadness {
                object_id: b0,
                card_id: b1,
                payment_mode: b2,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
                .then_with(|| cmp_val(a1, b1))
                .then_with(|| cmp_val(a2, b2))
        }
        GameAction::DecideOptionalEffect { accept: a0 } => {
            let GameAction::DecideOptionalEffect { accept: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseResolutionOptionalPaymentBranch { choice: a0 } => {
            let GameAction::ChooseResolutionOptionalPaymentBranch { choice: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::RespondToSpliceOffer { card: a0 } => {
            let GameAction::RespondToSpliceOffer { card: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::DecideOptionalEffectAndRemember {
            choice: a0,
            scope: a1,
        } => {
            let GameAction::DecideOptionalEffectAndRemember {
                choice: b0,
                scope: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::PayUnlessCost { pay: a0 } => {
            let GameAction::PayUnlessCost { pay: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::SayPhrase {
            payment: a0,
            seq: a1,
            at_ms: a2,
            report: a3,
        } => {
            let GameAction::SayPhrase {
                payment: b0,
                seq: b1,
                at_ms: b2,
                report: b3,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
                .then_with(|| cmp_val(a1, b1))
                .then_with(|| cmp_val(a2, b2))
                .then_with(|| cmp_val(a3, b3))
        }
        GameAction::ChooseUnlessCostBranch { choice: a0 } => {
            let GameAction::ChooseUnlessCostBranch { choice: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseActivationCostBranch { index: a0 } => {
            let GameAction::ChooseActivationCostBranch { index: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::PayCombatTax { accept: a0 } => {
            let GameAction::PayCombatTax { accept: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::ChooseRingBearer { target: a0 } => {
            let GameAction::ChooseRingBearer { target: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChoosePair { partner: a0 } => {
            let GameAction::ChoosePair { partner: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::ChooseDungeon { dungeon: a0 } => {
            let GameAction::ChooseDungeon { dungeon: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::ChooseDungeonRoom { room_index: a0 } => {
            let GameAction::ChooseDungeonRoom { room_index: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::UnlockRoomDoor {
            object_id: a0,
            door: a1,
        } => {
            let GameAction::UnlockRoomDoor {
                object_id: b0,
                door: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::RollPlanarDie => {
            let GameAction::RollPlanarDie = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            Ordering::Equal
        }
        GameAction::ChooseRoomDoor {
            object_id: a0,
            op: a1,
            door: a2,
        } => {
            let GameAction::ChooseRoomDoor {
                object_id: b0,
                op: b1,
                door: b2,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
                .then_with(|| cmp_val(a1, b1))
                .then_with(|| cmp_val(a2, b2))
        }
        GameAction::TapForConvoke {
            object_id: a0,
            mana_type: a1,
        } => {
            let GameAction::TapForConvoke {
                object_id: b0,
                mana_type: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::HarmonizeTap { creature_id: a0 } => {
            let GameAction::HarmonizeTap { creature_id: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseSecretAgendaNames { names: a0 } => {
            let GameAction::ChooseSecretAgendaNames { names: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::DeclareCompanion { choice: a0 } => {
            let GameAction::DeclareCompanion { choice: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::CompanionToHand => {
            let GameAction::CompanionToHand = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            Ordering::Equal
        }
        // CR 116.2c: the group key is the semantic identity, followed by the
        // engine-authored display payload so this remains a true total order
        // over every `GameAction` field even for forged wire actions.
        GameAction::EndContinuousEffect {
            group: a0,
            source_name: a1,
            cost: a2,
        } => {
            let GameAction::EndContinuousEffect {
                group: b0,
                source_name: b1,
                cost: b2,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
                .then_with(|| cmp_val(a1, b1))
                .then_with(|| cmp_val(a2, b2))
        }
        GameAction::BeginResolveAll {
            max_resolutions: a0,
            scope: a1,
        } => {
            let GameAction::BeginResolveAll {
                max_resolutions: b0,
                scope: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::RespondResolveAllConsent {
            epoch: a0,
            decision: a1,
        } => {
            let GameAction::RespondResolveAllConsent {
                epoch: b0,
                decision: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::RevokeResolveAllConsent {
            epoch: a0,
            representative: a1,
        } => {
            let GameAction::RevokeResolveAllConsent {
                epoch: b0,
                representative: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::DiscoverChoice { choice: a0 } => {
            let GameAction::DiscoverChoice { choice: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::GraveyardPaidCastChoice { choice: a0 } => {
            let GameAction::GraveyardPaidCastChoice { choice: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::CascadeChoice { choice: a0 } => {
            let GameAction::CascadeChoice { choice: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::RippleChoice { choice: a0 } => {
            let GameAction::RippleChoice { choice: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::FreeCastWindowChoice { selection: a0 } => {
            let GameAction::FreeCastWindowChoice { selection: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseTopOrBottom { top: a0 } => {
            let GameAction::ChooseTopOrBottom { top: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::ChooseMutateMergeSide { side: a0 } => {
            let GameAction::ChooseMutateMergeSide { side: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::CipherEncode { creature: a0 } => {
            let GameAction::CipherEncode { creature: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::ChooseLegend { keep: a0 } => {
            let GameAction::ChooseLegend { keep: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::ChooseBattleProtector { protector: a0 } => {
            let GameAction::ChooseBattleProtector { protector: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::AssignSectors { assignments: a0 } => {
            let GameAction::AssignSectors { assignments: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_assign_sectors(a0, b0)
        }
        GameAction::DeployCreature {
            creature: a0,
            recipient: a1,
        } => {
            let GameAction::DeployCreature {
                creature: b0,
                recipient: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::SetAutoPass { mode: a0 } => {
            let GameAction::SetAutoPass { mode: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::CancelAutoPass => {
            let GameAction::CancelAutoPass = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            Ordering::Equal
        }
        GameAction::SetPhaseStops { stops: a0 } => {
            let GameAction::SetPhaseStops { stops: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            {
                cmp_val(a0, b0)
            }
        }
        GameAction::SetPriorityPassingMode {
            mode: a0,
            boundary: a1,
        } => {
            let GameAction::SetPriorityPassingMode {
                mode: b0,
                boundary: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::SetPriorityYield { op: a0 } => {
            let GameAction::SetPriorityYield { op: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::SetMayTriggerAutoChoice { op: a0 } => {
            let GameAction::SetMayTriggerAutoChoice { op: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::UnAction { action: a0 } => {
            let GameAction::UnAction { action: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::SetTriggerOrderTemplate { op: a0 } => {
            let GameAction::SetTriggerOrderTemplate { op: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::SetLoopRecordingKey { key: a0 } => {
            let GameAction::SetLoopRecordingKey { key: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::AssignCombatDamage {
            mode: a0,
            assignments: a1,
            trample_damage: a2,
            controller_damage: a3,
        } => {
            let GameAction::AssignCombatDamage {
                mode: b0,
                assignments: b1,
                trample_damage: b2,
                controller_damage: b3,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
                .then_with(|| cmp_val(a1, b1))
                .then_with(|| cmp_val(a2, b2))
                .then_with(|| cmp_val(a3, b3))
        }
        GameAction::AssignBlockerDamage { assignments: a0 } => {
            let GameAction::AssignBlockerDamage { assignments: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::DistributeAmong { distribution: a0 } => {
            let GameAction::DistributeAmong { distribution: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseCounterMoveDistribution { selections: a0 } => {
            let GameAction::ChooseCounterMoveDistribution { selections: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseCountersToRemove { response: a0 } => {
            let GameAction::ChooseCountersToRemove { response: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::SubmitPayAmount { amount: a0 } => {
            let GameAction::SubmitPayAmount { amount: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::RetargetSpell { new_targets: a0 } => {
            let GameAction::RetargetSpell { new_targets: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::LearnDecision { choice: a0 } => {
            let GameAction::LearnDecision { choice: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::SelectCategoryPermanents { choices: a0 } => {
            let GameAction::SelectCategoryPermanents { choices: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseKeptCreatures { kept: a0 } => {
            let GameAction::ChooseKeptCreatures { kept: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseKeptPermanents { kept: a0 } => {
            let GameAction::ChooseKeptPermanents { kept: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseX { value: a0 } => {
            let GameAction::ChooseX { value: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::SubmitPhyrexianChoices { choices: a0 } => {
            let GameAction::SubmitPhyrexianChoices { choices: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseManaColor {
            choice: a0,
            count: a1,
        } => {
            let GameAction::ChooseManaColor {
                choice: b0,
                count: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::PayManaAbilityMana { payment: a0 } => {
            let GameAction::PayManaAbilityMana { payment: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::CastPreparedCopy { source: a0 } => {
            let GameAction::CastPreparedCopy { source: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::ChooseSpecializeColor { color: a0 } => {
            let GameAction::ChooseSpecializeColor { color: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::CastParadigmCopy { source: a0 } => {
            let GameAction::CastParadigmCopy { source: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::PassParadigmOffer => {
            let GameAction::PassParadigmOffer = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            Ordering::Equal
        }
        GameAction::Debug(a0) => {
            let GameAction::Debug(b0) = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_debug_action(a0, b0)
        }
        GameAction::GrantDebugPermission { player_id: a0 } => {
            let GameAction::GrantDebugPermission { player_id: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::RevokeDebugPermission { player_id: a0 } => {
            let GameAction::RevokeDebugPermission { player_id: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::Concede { player_id: a0 } => {
            let GameAction::Concede { player_id: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::DeclareShortcut {
            count: a0,
            template: a1,
        } => {
            let GameAction::DeclareShortcut {
                count: b0,
                template: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        GameAction::RespondToShortcut { response: a0 } => {
            let GameAction::RespondToShortcut { response: b0 } = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        GameAction::DeclineShortcut => {
            let GameAction::DeclineShortcut = b else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            Ordering::Equal
        }
        GameAction::PrecastCopyShortcut {
            epoch: a0,
            response: a1,
        } => {
            let GameAction::PrecastCopyShortcut {
                epoch: b0,
                response: b1,
            } = b
            else {
                unreachable!("cmp_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
    }
}

/// Cold-path order over `DebugAction`. Debug actions never appear in
/// `legal_actions()` / AI candidate scoring, so this only needs to be total and
/// deterministic. It orders by variant (declaration order via
/// [`debug_action_rank`]) then by the `Ord`-comparable payload fields; `Keyword`
/// (not `Ord`) is compared through its `KeywordKind` discriminant, and
/// `TokenCharacteristics` through its scalar/`Ord` fields.
pub fn cmp_debug_action(a: &DebugAction, b: &DebugAction) -> Ordering {
    debug_action_rank(a)
        .cmp(&debug_action_rank(b))
        .then_with(|| cmp_debug_action_payload(a, b))
}

/// Declaration-order rank for a `DebugAction` variant. Exhaustive: adding a new
/// variant is a compile error here, forcing the ordering to be extended.
fn debug_action_rank(a: &DebugAction) -> u16 {
    match a {
        DebugAction::MoveToZone { .. } => 0,
        DebugAction::CreateCard { .. } => 1,
        DebugAction::RemoveObject { .. } => 2,
        DebugAction::Sacrifice { .. } => 3,
        DebugAction::DrawCards { .. } => 4,
        DebugAction::Mill { .. } => 5,
        DebugAction::Reveal { .. } => 6,
        DebugAction::ShuffleLibrary { .. } => 7,
        DebugAction::Proliferate { .. } => 8,
        DebugAction::SetBasePowerToughness { .. } => 9,
        DebugAction::ModifyCounters { .. } => 10,
        DebugAction::SetTapped { .. } => 11,
        DebugAction::SetPrepared { .. } => 12,
        DebugAction::SetController { .. } => 13,
        DebugAction::SetSummoningSickness { .. } => 14,
        DebugAction::SetFaceState { .. } => 15,
        DebugAction::Attach { .. } => 16,
        DebugAction::Detach { .. } => 17,
        DebugAction::GrantKeyword { .. } => 18,
        DebugAction::RemoveKeyword { .. } => 19,
        DebugAction::SetLife { .. } => 20,
        DebugAction::GainLife { .. } => 21,
        DebugAction::LoseLife { .. } => 22,
        DebugAction::ModifyPlayerCounters { .. } => 23,
        DebugAction::ModifyEnergy { .. } => 24,
        DebugAction::GivePlayerCounters { .. } => 25,
        DebugAction::GiveEnergy { .. } => 26,
        DebugAction::AddMana { .. } => 27,
        DebugAction::SetInfiniteMana { .. } => 28,
        DebugAction::SetPhase { .. } => 29,
        DebugAction::RunStateBasedActions => 30,
        DebugAction::CreateToken { .. } => 31,
        DebugAction::CreateTokenCopy { .. } => 32,
    }
}

/// Compares payloads of two debug actions with the same discriminant.
/// Exhaustive on `DebugAction`; mismatched variants `unreachable!`.
fn cmp_debug_action_payload(a: &DebugAction, b: &DebugAction) -> Ordering {
    match a {
        DebugAction::MoveToZone {
            object_id: a0,
            to_zone: a1,
            library_position: a2,
            simulate: a3,
        } => {
            let DebugAction::MoveToZone {
                object_id: b0,
                to_zone: b1,
                library_position: b2,
                simulate: b3,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
                .then_with(|| cmp_val(a1, b1))
                .then_with(|| cmp_opt_library_position(a2, b2))
                .then_with(|| cmp_val(a3, b3))
        }
        DebugAction::CreateCard {
            card_name: a0,
            owner: a1,
            zone: a2,
            count: a3,
            attach_to: a4,
            run_etb: a5,
            nonlegendary: a6,
            creation_kind: a7,
        } => {
            let DebugAction::CreateCard {
                card_name: b0,
                owner: b1,
                zone: b2,
                count: b3,
                attach_to: b4,
                run_etb: b5,
                nonlegendary: b6,
                creation_kind: b7,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
                .then_with(|| cmp_val(a1, b1))
                .then_with(|| cmp_val(a2, b2))
                .then_with(|| cmp_val(a3, b3))
                .then_with(|| cmp_val(a4, b4))
                .then_with(|| cmp_val(a5, b5))
                .then_with(|| cmp_val(a6, b6))
                .then_with(|| cmp_val(a7, b7))
        }
        DebugAction::RemoveObject { object_id: a0 } => {
            let DebugAction::RemoveObject { object_id: b0 } = b else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        DebugAction::Sacrifice { object_id: a0 } => {
            let DebugAction::Sacrifice { object_id: b0 } = b else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        DebugAction::DrawCards {
            player_id: a0,
            count: a1,
        } => {
            let DebugAction::DrawCards {
                player_id: b0,
                count: b1,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        DebugAction::Mill {
            player_id: a0,
            count: a1,
        } => {
            let DebugAction::Mill {
                player_id: b0,
                count: b1,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        DebugAction::Reveal {
            player_id: a0,
            count: a1,
        } => {
            let DebugAction::Reveal {
                player_id: b0,
                count: b1,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        DebugAction::ShuffleLibrary { player_id: a0 } => {
            let DebugAction::ShuffleLibrary { player_id: b0 } = b else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        DebugAction::Proliferate { player_id: a0 } => {
            let DebugAction::Proliferate { player_id: b0 } = b else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        DebugAction::SetBasePowerToughness {
            object_id: a0,
            power: a1,
            toughness: a2,
        } => {
            let DebugAction::SetBasePowerToughness {
                object_id: b0,
                power: b1,
                toughness: b2,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
                .then_with(|| cmp_val(a1, b1))
                .then_with(|| cmp_val(a2, b2))
        }
        DebugAction::ModifyCounters {
            object_id: a0,
            counter_type: a1,
            delta: a2,
        } => {
            let DebugAction::ModifyCounters {
                object_id: b0,
                counter_type: b1,
                delta: b2,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
                .then_with(|| cmp_val(a1, b1))
                .then_with(|| cmp_val(a2, b2))
        }
        DebugAction::SetTapped {
            object_id: a0,
            tapped: a1,
        } => {
            let DebugAction::SetTapped {
                object_id: b0,
                tapped: b1,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        DebugAction::SetPrepared {
            object_id: a0,
            prepared: a1,
        } => {
            let DebugAction::SetPrepared {
                object_id: b0,
                prepared: b1,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        DebugAction::SetController {
            object_id: a0,
            controller: a1,
        } => {
            let DebugAction::SetController {
                object_id: b0,
                controller: b1,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        DebugAction::SetSummoningSickness {
            object_id: a0,
            sick: a1,
        } => {
            let DebugAction::SetSummoningSickness {
                object_id: b0,
                sick: b1,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        DebugAction::SetFaceState {
            object_id: a0,
            face_down: a1,
            transformed: a2,
            flipped: a3,
        } => {
            let DebugAction::SetFaceState {
                object_id: b0,
                face_down: b1,
                transformed: b2,
                flipped: b3,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
                .then_with(|| cmp_val(a1, b1))
                .then_with(|| cmp_val(a2, b2))
                .then_with(|| cmp_val(a3, b3))
        }
        DebugAction::Attach {
            object_id: a0,
            target: a1,
        } => {
            let DebugAction::Attach {
                object_id: b0,
                target: b1,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        DebugAction::Detach { object_id: a0 } => {
            let DebugAction::Detach { object_id: b0 } = b else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
        }
        DebugAction::GrantKeyword {
            object_id: a0,
            keyword: a1,
        } => {
            let DebugAction::GrantKeyword {
                object_id: b0,
                keyword: b1,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(&a1.kind(), &b1.kind()))
        }
        DebugAction::RemoveKeyword {
            object_id: a0,
            keyword: a1,
        } => {
            let DebugAction::RemoveKeyword {
                object_id: b0,
                keyword: b1,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(&a1.kind(), &b1.kind()))
        }
        DebugAction::SetLife {
            player_id: a0,
            life: a1,
        } => {
            let DebugAction::SetLife {
                player_id: b0,
                life: b1,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        DebugAction::GainLife {
            player_id: a0,
            amount: a1,
        } => {
            let DebugAction::GainLife {
                player_id: b0,
                amount: b1,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        DebugAction::LoseLife {
            player_id: a0,
            amount: a1,
        } => {
            let DebugAction::LoseLife {
                player_id: b0,
                amount: b1,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        DebugAction::ModifyPlayerCounters {
            player_id: a0,
            counter_kind: a1,
            delta: a2,
        } => {
            let DebugAction::ModifyPlayerCounters {
                player_id: b0,
                counter_kind: b1,
                delta: b2,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
                .then_with(|| cmp_val(a1, b1))
                .then_with(|| cmp_val(a2, b2))
        }
        DebugAction::ModifyEnergy {
            player_id: a0,
            delta: a1,
        } => {
            let DebugAction::ModifyEnergy {
                player_id: b0,
                delta: b1,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        DebugAction::GivePlayerCounters {
            player_id: a0,
            counter_kind: a1,
            count: a2,
        } => {
            let DebugAction::GivePlayerCounters {
                player_id: b0,
                counter_kind: b1,
                count: b2,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
                .then_with(|| cmp_val(a1, b1))
                .then_with(|| cmp_val(a2, b2))
        }
        DebugAction::GiveEnergy {
            player_id: a0,
            count: a1,
        } => {
            let DebugAction::GiveEnergy {
                player_id: b0,
                count: b1,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        DebugAction::AddMana {
            player_id: a0,
            mana: a1,
        } => {
            let DebugAction::AddMana {
                player_id: b0,
                mana: b1,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        DebugAction::SetInfiniteMana {
            player_id: a0,
            enabled: a1,
        } => {
            let DebugAction::SetInfiniteMana {
                player_id: b0,
                enabled: b1,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        DebugAction::SetPhase {
            phase: a0,
            active_player: a1,
        } => {
            let DebugAction::SetPhase {
                phase: b0,
                active_player: b1,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0).then_with(|| cmp_val(a1, b1))
        }
        DebugAction::RunStateBasedActions => {
            let DebugAction::RunStateBasedActions = b else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            Ordering::Equal
        }
        DebugAction::CreateToken {
            request: a0,
            count: a1,
            run_etb: a2,
        } => {
            let DebugAction::CreateToken {
                request: b0,
                count: b1,
                run_etb: b2,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_debug_token_request(a0, b0)
                .then_with(|| cmp_val(a1, b1))
                .then_with(|| cmp_val(a2, b2))
        }
        DebugAction::CreateTokenCopy {
            source_id: a0,
            owner: a1,
            count: a2,
            nonlegendary: a3,
        } => {
            let DebugAction::CreateTokenCopy {
                source_id: b0,
                owner: b1,
                count: b2,
                nonlegendary: b3,
            } = b
            else {
                unreachable!("cmp_debug_action_payload: same-variant invariant");
            };
            cmp_val(a0, b0)
                .then_with(|| cmp_val(a1, b1))
                .then_with(|| cmp_val(a2, b2))
                .then_with(|| cmp_val(a3, b3))
        }
    }
}

/// Cold-path order over `Option<LibraryPosition>`. `LibraryPosition` cannot
/// derive `Ord` because `BeneathTop { depth }` carries a non-`Ord`
/// `QuantityExpr`; same-variant `BeneathTop` and `RandomWithinTop` values
/// therefore tie-break as `Equal` (sufficient for this cold debug path).
fn cmp_opt_library_position(a: &Option<LibraryPosition>, b: &Option<LibraryPosition>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(a), Some(b)) => cmp_library_position(a, b),
    }
}

fn cmp_library_position(a: &LibraryPosition, b: &LibraryPosition) -> Ordering {
    fn rank(p: &LibraryPosition) -> u8 {
        match p {
            LibraryPosition::Top => 0,
            LibraryPosition::Bottom => 1,
            LibraryPosition::NthFromTop { .. } => 2,
            LibraryPosition::BeneathTop { .. } => 3,
            LibraryPosition::RandomWithinTop { .. } => 4,
        }
    }
    rank(a).cmp(&rank(b)).then_with(|| match (a, b) {
        (LibraryPosition::NthFromTop { n: a0 }, LibraryPosition::NthFromTop { n: b0 }) => {
            cmp_val(a0, b0)
        }
        // These variants carry a non-`Ord` `QuantityExpr`; equal-rank fallback.
        _ => Ordering::Equal,
    })
}

/// Cold-path order over `DebugTokenRequest`. `Preset` sorts before `Custom`;
/// within each, orders by owner then the `Ord`-comparable fields. The
/// non-`Ord` `TokenCharacteristics` is compared only through its
/// `display_name` (sufficient for a deterministic total order on this cold path).
fn cmp_debug_token_request(a: &DebugTokenRequest, b: &DebugTokenRequest) -> Ordering {
    fn rank(r: &DebugTokenRequest) -> u8 {
        match r {
            DebugTokenRequest::Preset { .. } => 0,
            DebugTokenRequest::Custom { .. } => 1,
        }
    }

    rank(a).cmp(&rank(b)).then_with(|| match (a, b) {
        (
            DebugTokenRequest::Preset {
                preset_id: a0,
                owner: a1,
                power_override: a2,
                toughness_override: a3,
                enter_with_counters: a4,
            },
            DebugTokenRequest::Preset {
                preset_id: b0,
                owner: b1,
                power_override: b2,
                toughness_override: b3,
                enter_with_counters: b4,
            },
        ) => cmp_val(a1, b1)
            .then_with(|| cmp_val(a0, b0))
            .then_with(|| cmp_val(a2, b2))
            .then_with(|| cmp_val(a3, b3))
            .then_with(|| cmp_val(a4, b4)),
        (
            DebugTokenRequest::Custom {
                owner: a0,
                characteristics: a1,
                enter_with_counters: a2,
            },
            DebugTokenRequest::Custom {
                owner: b0,
                characteristics: b1,
                enter_with_counters: b2,
            },
        ) => cmp_val(a0, b0)
            .then_with(|| cmp_val(&a1.display_name, &b1.display_name))
            .then_with(|| cmp_val(a2, b2)),
        // Unreachable: reached only after `rank` compared `Equal`.
        _ => Ordering::Equal,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::decision_template::{
        DecisionGroupKey, DecisionKind, DecisionTemplate, IterationCount, ReplayMode,
    };
    use crate::game::combat::AttackTarget;
    use crate::types::actions::ResolveAllScope;
    use crate::types::actions::{
        MayTriggerAutoChoiceOp, PrecastCopyShortcutResponse, ResolveAllConsentDecision,
    };
    use crate::types::game_state::{
        CastPaymentMode, EndEffectGroupId, MayTriggerAutoChoiceKey, MayTriggerAutoChoiceSelector,
        MayTriggerOrigin, ReplacementAutoChoiceId,
    };
    use crate::types::identifiers::ObjectId;
    use crate::types::mana::{ManaCost, ManaCostShard};
    use crate::types::player::PlayerId;

    #[test]
    fn replacement_removal_orders_opaque_selectors() {
        let id = ReplacementAutoChoiceId("r".to_owned() + &"a".repeat(64));
        assert_distinct_order(
            GameAction::SetReplacementAutoChoice {
                selector: Some(id.clone()),
            },
            GameAction::SetReplacementAutoChoice {
                selector: Some(ReplacementAutoChoiceId("r".to_owned() + &"b".repeat(64))),
            },
        );
        assert_distinct_order(
            GameAction::SetReplacementAutoChoice { selector: Some(id) },
            GameAction::SetReplacementAutoChoice { selector: None },
        );
    }

    fn assert_distinct_order(a: GameAction, b: GameAction) {
        assert_ne!(a.cmp_stable(&b), Ordering::Equal);
        assert_eq!(a.cmp_stable(&b), b.cmp_stable(&a).reverse());
    }

    fn activation(source: u64, ability_index: usize, payment_mode: CastPaymentMode) -> GameAction {
        GameAction::ActivateAbility {
            source_id: ObjectId(source),
            ability_index,
            payment_mode,
        }
    }

    /// An activation's payment mode is part of its payload: the Auto and Manual
    /// siblings of one ability are distinct actions with a total, antisymmetric
    /// order, compared after the source and ability index.
    #[test]
    fn activate_ability_orders_its_payment_mode_after_source_and_index() {
        let modes = [
            CastPaymentMode::Auto,
            CastPaymentMode::AutoExceptSacrificialMana,
            CastPaymentMode::Manual,
        ];
        for (i, a) in modes.iter().enumerate() {
            for b in modes.iter().skip(i + 1) {
                assert_distinct_order(activation(3, 1, *a), activation(3, 1, *b));
            }
            assert_eq!(
                activation(3, 1, *a).cmp_stable(&activation(3, 1, *a)),
                Ordering::Equal,
                "an identical activation payload compares equal"
            );
        }
        // Source and ability index still take precedence over the mode.
        assert_eq!(
            activation(3, 1, CastPaymentMode::Manual).cmp_stable(&activation(
                4,
                0,
                CastPaymentMode::Auto
            )),
            Ordering::Less
        );
        assert_eq!(
            activation(3, 0, CastPaymentMode::Manual).cmp_stable(&activation(
                3,
                1,
                CastPaymentMode::Auto
            )),
            Ordering::Less
        );
    }

    fn land_tap(object_id: u64, payment_mode: CastPaymentMode) -> GameAction {
        GameAction::TapLandForMana {
            selection: crate::types::mana::ManaSourceSelection {
                source: crate::types::identifiers::ObjectIncarnationRef {
                    object_id: ObjectId(object_id),
                    incarnation: 0,
                },
                ability_index: Some(0),
                mana_type: crate::types::mana::ManaType::Green,
                output: crate::types::mana::ManaSourceOutput::Concrete(
                    crate::types::mana::ManaType::Green,
                ),
                atomic_combination: None,
                restrictions: Vec::new(),
                penalty: crate::types::mana::ManaSourcePenalty::None,
                taps_for_mana: Vec::new(),
            },
            payment_mode,
        }
    }

    /// CR 605.3a + CR 602.2b: a land tap's payment mode is part of its payload,
    /// as an activation's is: the Auto and Manual siblings of one land tap are
    /// distinct actions with a total, antisymmetric order, compared after the
    /// selection.
    #[test]
    fn tap_land_for_mana_orders_its_payment_mode_after_the_selection() {
        let modes = [
            CastPaymentMode::Auto,
            CastPaymentMode::AutoExceptSacrificialMana,
            CastPaymentMode::Manual,
        ];
        for (i, a) in modes.iter().enumerate() {
            for b in modes.iter().skip(i + 1) {
                assert_distinct_order(land_tap(3, *a), land_tap(3, *b));
            }
            assert_eq!(
                land_tap(3, *a).cmp_stable(&land_tap(3, *a)),
                Ordering::Equal,
                "an identical land-tap payload compares equal"
            );
        }
        // The selection still takes precedence over the mode.
        assert_eq!(
            land_tap(3, CastPaymentMode::Manual).cmp_stable(&land_tap(4, CastPaymentMode::Auto)),
            Ordering::Less
        );
    }

    #[test]
    fn newer_action_variants_compare_their_payloads() {
        assert_distinct_order(
            GameAction::BeginResolveAll {
                max_resolutions: 1,
                scope: ResolveAllScope::Own,
            },
            GameAction::BeginResolveAll {
                max_resolutions: 2,
                scope: ResolveAllScope::Own,
            },
        );
        assert_distinct_order(
            GameAction::RespondResolveAllConsent {
                epoch: 1,
                decision: ResolveAllConsentDecision::Grant,
            },
            GameAction::RespondResolveAllConsent {
                epoch: 1,
                decision: ResolveAllConsentDecision::Decline,
            },
        );
        assert_distinct_order(
            GameAction::RevokeResolveAllConsent {
                epoch: 1,
                representative: PlayerId(0),
            },
            GameAction::RevokeResolveAllConsent {
                epoch: 1,
                representative: PlayerId(1),
            },
        );
        assert_distinct_order(
            GameAction::EndContinuousEffect {
                group: EndEffectGroupId(1),
                source_name: "Calming Licid".to_string(),
                cost: ManaCost::Cost {
                    shards: vec![ManaCostShard::White],
                    generic: 0,
                },
            },
            GameAction::EndContinuousEffect {
                group: EndEffectGroupId(1),
                source_name: "Calming Licid".to_string(),
                cost: ManaCost::Cost {
                    shards: vec![ManaCostShard::Blue],
                    generic: 0,
                },
            },
        );
        assert_distinct_order(
            GameAction::ChooseMeldPair {
                source_id: ObjectId(1),
                partner_id: ObjectId(2),
            },
            GameAction::ChooseMeldPair {
                source_id: ObjectId(1),
                partner_id: ObjectId(3),
            },
        );
        assert_distinct_order(
            GameAction::ChooseEntryAttackTarget {
                target: AttackTarget::Player(PlayerId(0)),
            },
            GameAction::ChooseEntryAttackTarget {
                target: AttackTarget::Player(PlayerId(1)),
            },
        );
        assert_distinct_order(
            GameAction::ChoosePileOpponent {
                opponent: PlayerId(0),
            },
            GameAction::ChoosePileOpponent {
                opponent: PlayerId(1),
            },
        );
        assert_distinct_order(
            GameAction::ChooseAnnouncingOpponent {
                opponent: PlayerId(0),
            },
            GameAction::ChooseAnnouncingOpponent {
                opponent: PlayerId(1),
            },
        );
        assert_distinct_order(
            GameAction::ChooseGiftRecipient {
                opponent: PlayerId(0),
            },
            GameAction::ChooseGiftRecipient {
                opponent: PlayerId(1),
            },
        );
        assert_distinct_order(
            GameAction::SetMayTriggerAutoChoice {
                op: MayTriggerAutoChoiceOp::Remove {
                    selector: MayTriggerAutoChoiceSelector::exact(MayTriggerAutoChoiceKey {
                        player: PlayerId(0),
                        source_id: ObjectId(1),
                        origin: MayTriggerOrigin::Printed { trigger_index: 0 },
                    }),
                },
            },
            GameAction::SetMayTriggerAutoChoice {
                op: MayTriggerAutoChoiceOp::Remove {
                    selector: MayTriggerAutoChoiceSelector::exact(MayTriggerAutoChoiceKey {
                        player: PlayerId(0),
                        source_id: ObjectId(2),
                        origin: MayTriggerOrigin::Printed { trigger_index: 0 },
                    }),
                },
            },
        );
        assert_distinct_order(
            GameAction::ChooseKeptPermanents {
                kept: vec![ObjectId(1)],
            },
            GameAction::ChooseKeptPermanents {
                kept: vec![ObjectId(2)],
            },
        );
        assert_distinct_order(
            GameAction::DeclareShortcut {
                count: IterationCount::Fixed(1),
                template: None,
            },
            GameAction::DeclareShortcut {
                count: IterationCount::Fixed(1),
                template: Some(DecisionTemplate {
                    owner: PlayerId(0),
                    decisions: vec![],
                    replay: ReplayMode::Static,
                    key: DecisionGroupKey::from_sources(&[], DecisionKind::LoopChoice),
                }),
            },
        );
        assert_distinct_order(
            GameAction::RespondToShortcut {
                response: crate::analysis::loop_check::ShortcutResponse::Accept,
            },
            GameAction::RespondToShortcut {
                response: crate::analysis::loop_check::ShortcutResponse::Shorten {
                    at_iteration: 1,
                },
            },
        );
        assert_distinct_order(
            GameAction::PrecastCopyShortcut {
                epoch: 1,
                response: PrecastCopyShortcutResponse::Accept,
            },
            GameAction::PrecastCopyShortcut {
                epoch: 2,
                response: PrecastCopyShortcutResponse::Accept,
            },
        );
        assert_distinct_order(
            GameAction::BeginResolveAll {
                max_resolutions: 1,
                scope: ResolveAllScope::Own,
            },
            GameAction::BeginResolveAll {
                max_resolutions: 2,
                scope: ResolveAllScope::Own,
            },
        );
        assert_distinct_order(
            GameAction::RespondResolveAllConsent {
                epoch: 1,
                decision: ResolveAllConsentDecision::Grant,
            },
            GameAction::RespondResolveAllConsent {
                epoch: 1,
                decision: ResolveAllConsentDecision::Decline,
            },
        );
        assert_distinct_order(
            GameAction::RevokeResolveAllConsent {
                epoch: 1,
                representative: PlayerId(0),
            },
            GameAction::RevokeResolveAllConsent {
                epoch: 1,
                representative: PlayerId(1),
            },
        );
    }
}
