//! `KeepablesByLandCount` — baseline land-count + castability mulligan policy.
//!
//! CR 103.5: deciding whether to keep or mulligan an opening hand. This
//! policy is the deck-agnostic baseline — it checks land count, color
//! availability, and early castability.
//!
//! The minimum kept-hand size is NOT this policy's concern — it belongs to
//! `card_floor::MulliganCardFloor`, the single process-level authority, whose
//! `ForceKeep` outranks every verdict below.
//!
//! CR 103.5: under the London mulligan every redraw is a full seven-card hand
//! (the bottoming comes after the keep), so the land floor below applies to the
//! drawn hand at every mulligan depth. A one-land seven stays one land after
//! bottoming and leaves the AI stuck on lands for the whole game.
//!
//! Outcomes are translated into structured `MulliganScore` verdicts:
//! - Post-2-mulligan lenient accept (land floor met + has spell) →
//!   `Score { +2.0 }`. Lenient means "no flood or curve checks", not "one land".
//! - Post-2-mulligan lenient reject (below the land floor or no spell) →
//!   `ForceMulligan`.
//! - Full-size hand with bad land ratio → `ForceMulligan`.
//! - Full-size hand with no early-castable spell → `ForceMulligan`.
//! - Seven-card two-lander without enough cheap plays to bridge to a third land
//!   (two on the play, one on the draw) → `ForceMulligan`.
//! - Full-size hand that passes all checks → `Score { +3.0 }`.

use engine::types::card_type::CoreType;
use engine::types::game_state::GameState;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType};

use crate::features::DeckFeatures;
use crate::plan::PlanSnapshot;
use crate::policies::registry::{PolicyId, PolicyReason};

use super::{
    has_spell_face, is_land_source, modal_back_face, MulliganPolicy, MulliganScore, TurnOrder,
};

pub struct KeepablesByLandCount;

/// Land sources a hand of six or more cards must hold to be kept. Below this
/// the AI cannot make its second land drop without drawing into it.
const MIN_LAND_SOURCES: i64 = 2;

/// Highest mana value that counts as a "cheap play" for a two-land hand: a spell
/// the hand can cast on curve before it needs a third land.
const CHEAP_PLAY_MAX_MANA_VALUE: u32 = 2;

/// Land floor for a hand of `hand_size` cards. Short hands (a variant that deals
/// fewer than six) only need one land; everything else needs two.
fn min_land_sources(hand_size: usize) -> i64 {
    if hand_size >= 6 {
        MIN_LAND_SOURCES
    } else {
        1
    }
}

/// Cheap plays a two-land seven needs before it is a keep. On the play there is
/// no extra draw before the third land drop, so the hand must do more by itself.
fn required_cheap_plays(turn_order: TurnOrder) -> usize {
    match turn_order {
        TurnOrder::OnPlay => 2,
        TurnOrder::OnDraw => 1,
    }
}

impl MulliganPolicy for KeepablesByLandCount {
    fn id(&self) -> PolicyId {
        PolicyId::KeepablesByLandCount
    }

    fn evaluate(
        &self,
        hand: &[ObjectId],
        state: &GameState,
        _features: &DeckFeatures,
        _plan: &PlanSnapshot, // input-unused: land-count policy uses mulligan count directly
        turn_order: TurnOrder,
        mulligans_taken: u8,
    ) -> MulliganScore {
        let hand_size = hand.len();

        let mut land_count: i64 = 0;
        let mut land_only_count: i64 = 0;
        let mut spell_count: i64 = 0;
        let mut available_colors: Vec<ManaType> = Vec::new();
        let mut has_two_or_more_color_source = false;

        for &oid in hand.iter() {
            let Some(obj) = state.objects.get(&oid) else {
                continue;
            };
            if is_land_source(obj) {
                land_count += 1;
                let produced_colors = land_produced_color_types(obj);
                for mana_type in &produced_colors {
                    if !available_colors.contains(mana_type) {
                        available_colors.push(*mana_type);
                    }
                }
                if produced_colors.len() >= 2 {
                    has_two_or_more_color_source = true;
                }
            }
            if has_spell_face(obj) {
                spell_count += 1;
            } else {
                land_only_count += 1;
            }
        }

        let min_lands = min_land_sources(hand_size);

        // After 2+ mulligans, be lenient about flood and curve (bottoming sheds
        // surplus lands), but still require the land floor: the redraw is seven
        // cards, and a one-lander stays a one-lander after bottoming.
        // `MulliganCardFloor` force-keeps before this can chain toward zero.
        if mulligans_taken >= 2 {
            let has_spell = spell_count >= 1;
            if land_count >= min_lands && has_spell {
                return MulliganScore::Score {
                    delta: 2.0,
                    reason: PolicyReason::new("hand_lenient_after_mulligans")
                        .with_fact("hand_size", hand_size as i64)
                        .with_fact("land_count", land_count)
                        .with_fact("mulligans_taken", mulligans_taken as i64),
                };
            }
            return MulliganScore::ForceMulligan {
                reason: PolicyReason::new("hand_lenient_reject")
                    .with_fact("hand_size", hand_size as i64)
                    .with_fact("mulligans_taken", mulligans_taken as i64)
                    .with_fact("land_count", land_count)
                    .with_fact("min_lands", min_lands)
                    .with_fact("has_spell", i64::from(has_spell)),
            };
        }

        let land_ok = if hand_size >= 6 {
            land_count >= min_lands && land_only_count <= 5
        } else {
            land_count >= min_lands && spell_count >= 1
        };

        if !land_ok {
            let kind = if land_count < min_lands {
                "hand_too_few_lands"
            } else {
                "hand_too_many_lands"
            };
            return MulliganScore::ForceMulligan {
                reason: PolicyReason::new(kind)
                    .with_fact("hand_size", hand_size as i64)
                    .with_fact("land_count", land_count)
                    .with_fact("mulligans_taken", mulligans_taken as i64),
            };
        }

        // Castability check: count spells castable in the first 3 turns given
        // available land colors and expected mana progression.
        let castable_early = count_castable(
            hand,
            state,
            land_count as u32 + 1,
            &available_colors,
            has_two_or_more_color_source,
        );

        if castable_early == 0 && spell_count > 0 {
            return MulliganScore::ForceMulligan {
                reason: PolicyReason::new("hand_no_early_castable")
                    .with_fact("hand_size", hand_size as i64)
                    .with_fact("land_count", land_count)
                    .with_fact("spell_count", spell_count),
            };
        }

        // A free seven with exactly two lands needs cheap plays to bridge to the
        // third land; otherwise it stalls on two and should mulligan for three.
        // Only the free seven is held to this: after one mulligan the floor above
        // is enough.
        if mulligans_taken == 0 && hand_size >= 7 && land_count == MIN_LAND_SOURCES {
            let cheap_plays = count_castable(
                hand,
                state,
                CHEAP_PLAY_MAX_MANA_VALUE,
                &available_colors,
                has_two_or_more_color_source,
            );
            let required = required_cheap_plays(turn_order);
            if cheap_plays < required {
                return MulliganScore::ForceMulligan {
                    reason: PolicyReason::new("hand_two_lands_no_cheap_plays")
                        .with_fact("hand_size", hand_size as i64)
                        .with_fact("land_count", land_count)
                        .with_fact("cheap_plays", cheap_plays as i64)
                        .with_fact("required", required as i64),
                };
            }
        }

        MulliganScore::Score {
            delta: 3.0,
            reason: PolicyReason::new("hand_has_land_range")
                .with_fact("hand_size", hand_size as i64)
                .with_fact("land_count", land_count)
                .with_fact("castable_early", castable_early as i64),
        }
    }
}

/// Check whether the colors required by a spell's mana cost can be produced
/// by the available mana types (from lands in hand). Not a rule-bearing
/// function — a castability heuristic used only by this policy.
fn spell_colors_available(
    cost: &ManaCost,
    available: &[ManaType],
    has_two_or_more_color_source: bool,
) -> bool {
    let ManaCost::Cost { shards, .. } = cost else {
        return true; // NoCost or SelfManaCost — always castable
    };

    for shard in shards {
        let satisfied = match shard {
            ManaCostShard::White | ManaCostShard::PhyrexianWhite | ManaCostShard::TwoWhite => {
                available.contains(&ManaType::White)
            }
            ManaCostShard::Blue | ManaCostShard::PhyrexianBlue | ManaCostShard::TwoBlue => {
                available.contains(&ManaType::Blue)
            }
            ManaCostShard::Black | ManaCostShard::PhyrexianBlack | ManaCostShard::TwoBlack => {
                available.contains(&ManaType::Black)
            }
            ManaCostShard::Red | ManaCostShard::PhyrexianRed | ManaCostShard::TwoRed => {
                available.contains(&ManaType::Red)
            }
            ManaCostShard::Green | ManaCostShard::PhyrexianGreen | ManaCostShard::TwoGreen => {
                available.contains(&ManaType::Green)
            }
            ManaCostShard::WhiteBlue | ManaCostShard::PhyrexianWhiteBlue => {
                available.contains(&ManaType::White) || available.contains(&ManaType::Blue)
            }
            ManaCostShard::BlueBlack | ManaCostShard::PhyrexianBlueBlack => {
                available.contains(&ManaType::Blue) || available.contains(&ManaType::Black)
            }
            ManaCostShard::BlackRed | ManaCostShard::PhyrexianBlackRed => {
                available.contains(&ManaType::Black) || available.contains(&ManaType::Red)
            }
            ManaCostShard::RedGreen | ManaCostShard::PhyrexianRedGreen => {
                available.contains(&ManaType::Red) || available.contains(&ManaType::Green)
            }
            ManaCostShard::GreenWhite | ManaCostShard::PhyrexianGreenWhite => {
                available.contains(&ManaType::Green) || available.contains(&ManaType::White)
            }
            ManaCostShard::WhiteBlack | ManaCostShard::PhyrexianWhiteBlack => {
                available.contains(&ManaType::White) || available.contains(&ManaType::Black)
            }
            ManaCostShard::BlueRed | ManaCostShard::PhyrexianBlueRed => {
                available.contains(&ManaType::Blue) || available.contains(&ManaType::Red)
            }
            ManaCostShard::BlackGreen | ManaCostShard::PhyrexianBlackGreen => {
                available.contains(&ManaType::Black) || available.contains(&ManaType::Green)
            }
            ManaCostShard::RedWhite | ManaCostShard::PhyrexianRedWhite => {
                available.contains(&ManaType::Red) || available.contains(&ManaType::White)
            }
            ManaCostShard::GreenBlue | ManaCostShard::PhyrexianGreenBlue => {
                available.contains(&ManaType::Green) || available.contains(&ManaType::Blue)
            }
            ManaCostShard::Colorless
            | ManaCostShard::Snow
            | ManaCostShard::X
            | ManaCostShard::ColorlessWhite
            | ManaCostShard::ColorlessBlue
            | ManaCostShard::ColorlessBlack
            | ManaCostShard::ColorlessRed
            | ManaCostShard::ColorlessGreen => true,
            ManaCostShard::TwoOrMoreColorSource => has_two_or_more_color_source,
        };
        if !satisfied {
            return false;
        }
    }
    true
}

fn land_produced_color_types(obj: &engine::game::game_object::GameObject) -> Vec<ManaType> {
    let mut colors = Vec::new();
    if obj.card_types.core_types.contains(&CoreType::Land) {
        colors.extend(crate::mana_colors::land_produced_color_types(
            &obj.card_types.subtypes,
            &obj.abilities,
        ));
    }
    if let Some(face) = modal_back_face(obj) {
        if face.card_types.core_types.contains(&CoreType::Land) {
            for color in crate::mana_colors::land_produced_color_types(
                &face.card_types.subtypes,
                &face.abilities,
            ) {
                if !colors.contains(&color) {
                    colors.push(color);
                }
            }
        }
    }
    colors
}

/// Hand cards with a spell face (either face of an MDFC) whose mana value is at
/// most `max_mana_value` and whose colors the hand's lands can produce.
fn count_castable(
    hand: &[ObjectId],
    state: &GameState,
    max_mana_value: u32,
    available_colors: &[ManaType],
    has_two_or_more_color_source: bool,
) -> usize {
    hand.iter()
        .filter(|&&oid| {
            let Some(obj) = state.objects.get(&oid) else {
                return false;
            };
            spell_face_is_castable(
                &obj.card_types.core_types,
                &obj.mana_cost,
                max_mana_value,
                available_colors,
                has_two_or_more_color_source,
            ) || modal_back_face(obj).is_some_and(|face| {
                spell_face_is_castable(
                    &face.card_types.core_types,
                    &face.mana_cost,
                    max_mana_value,
                    available_colors,
                    has_two_or_more_color_source,
                )
            })
        })
        .count()
}

fn spell_face_is_castable(
    core_types: &[CoreType],
    mana_cost: &ManaCost,
    max_mana_value: u32,
    available_colors: &[ManaType],
    has_two_or_more_color_source: bool,
) -> bool {
    if core_types.contains(&CoreType::Land) || mana_cost.mana_value() > max_mana_value {
        return false;
    }
    spell_colors_available(mana_cost, available_colors, has_two_or_more_color_source)
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::game::printed_cards::snapshot_object_face;
    use engine::game::zones::create_object;
    use engine::types::card::LayoutKind;
    use engine::types::card_type::{CardType, CoreType};
    use engine::types::game_state::GameState;
    use engine::types::identifiers::CardId;
    use engine::types::mana::{ManaCost, ManaCostShard};
    use engine::types::player::PlayerId;
    use engine::types::zones::Zone;

    struct HandCard {
        name: String,
        core_types: Vec<CoreType>,
        subtypes: Vec<String>,
        mana_cost: ManaCost,
    }

    fn setup_game(hand_objs: Vec<HandCard>) -> GameState {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        // Clear auto-initialized hand (if any).
        state.players[player.0 as usize].hand.clear();
        for (idx, card) in hand_objs.into_iter().enumerate() {
            let oid = create_object(
                &mut state,
                CardId(1000 + idx as u64),
                player,
                card.name,
                Zone::Hand,
            );
            let obj = state.objects.get_mut(&oid).expect("just created");
            obj.card_types = CardType {
                supertypes: Vec::new(),
                core_types: card.core_types,
                subtypes: card.subtypes,
            };
            obj.mana_cost = card.mana_cost;
        }
        state
    }

    fn land(name: &str, subtype: &str) -> HandCard {
        HandCard {
            name: name.to_string(),
            core_types: vec![CoreType::Land],
            subtypes: vec![subtype.to_string()],
            mana_cost: ManaCost::NoCost,
        }
    }

    fn spell_cheap(name: &str, color: ManaCostShard) -> HandCard {
        HandCard {
            name: name.to_string(),
            core_types: vec![CoreType::Creature],
            subtypes: Vec::new(),
            mana_cost: ManaCost::Cost {
                shards: vec![color],
                generic: 0,
            },
        }
    }

    fn plan() -> PlanSnapshot {
        PlanSnapshot::default()
    }

    fn features() -> DeckFeatures {
        DeckFeatures::default()
    }

    fn add_modal_back_face(
        state: &mut GameState,
        object_id: ObjectId,
        core_types: Vec<CoreType>,
        subtypes: Vec<&str>,
        mana_cost: ManaCost,
    ) {
        let object = state.objects.get_mut(&object_id).expect("hand card");
        let mut back_face = snapshot_object_face(object);
        back_face.card_types = CardType {
            supertypes: Vec::new(),
            core_types,
            subtypes: subtypes.into_iter().map(String::from).collect(),
        };
        back_face.mana_cost = mana_cost;
        back_face.layout_kind = Some(LayoutKind::Modal);
        object.back_face = Some(back_face);
    }

    #[test]
    fn full_hand_with_ok_lands_keeps() {
        // 7-card hand: 3 Mountains + 4 Red creatures, all early-castable.
        let state = setup_game(vec![
            land("Mountain 1", "Mountain"),
            land("Mountain 2", "Mountain"),
            land("Mountain 3", "Mountain"),
            spell_cheap("Bolt 1", ManaCostShard::Red),
            spell_cheap("Bolt 2", ManaCostShard::Red),
            spell_cheap("Bolt 3", ManaCostShard::Red),
            spell_cheap("Bolt 4", ManaCostShard::Red),
        ]);
        let hand: Vec<_> = state.players[0].hand.iter().copied().collect();
        let score = KeepablesByLandCount.evaluate(
            &hand,
            &state,
            &features(),
            &plan(),
            TurnOrder::OnPlay,
            0,
        );
        match score {
            MulliganScore::Score { delta, reason } => {
                assert!(delta > 0.0);
                assert_eq!(reason.kind, "hand_has_land_range");
            }
            _ => panic!("expected Score"),
        }
    }

    #[test]
    fn spell_front_mdfc_land_back_counts_as_source_and_spell() {
        // One front spell / back Mountain MDFC plus an Island supplies two
        // viable land plays and a Red spell. The back face supplies the only
        // red source, so both face metadata and spell-face accounting matter.
        let mut state = setup_game(vec![
            spell_cheap("Modal Bolt", ManaCostShard::Red),
            land("Island", "Island"),
            spell_cheap("Bolt 1", ManaCostShard::Red),
            spell_cheap("Bolt 2", ManaCostShard::Red),
            spell_cheap("Bolt 3", ManaCostShard::Red),
            spell_cheap("Bolt 4", ManaCostShard::Red),
            spell_cheap("Bolt 5", ManaCostShard::Red),
        ]);
        let modal = state.players[0].hand[0];
        add_modal_back_face(
            &mut state,
            modal,
            vec![CoreType::Land],
            vec!["Mountain"],
            ManaCost::NoCost,
        );
        let hand: Vec<_> = state.players[0].hand.iter().copied().collect();

        let score = KeepablesByLandCount.evaluate(
            &hand,
            &state,
            &features(),
            &plan(),
            TurnOrder::OnPlay,
            0,
        );

        match score {
            MulliganScore::Score { reason, .. } => {
                assert_eq!(reason.kind, "hand_has_land_range");
                assert!(reason.facts.contains(&("land_count", 2)));
                assert!(reason.facts.contains(&("castable_early", 6)));
            }
            _ => panic!("expected MDFC hand to keep"),
        }
    }

    #[test]
    fn modal_spell_faces_prevent_flexible_hands_from_looking_flooded() {
        // These five MDFCs are spells as well as viable land sources. Treating
        // them as land-only would falsely reject the seven-card hand as flooded.
        let mut state = setup_game(vec![
            land("Island 1", "Island"),
            land("Island 2", "Island"),
            spell_cheap("Modal 1", ManaCostShard::Red),
            spell_cheap("Modal 2", ManaCostShard::Red),
            spell_cheap("Modal 3", ManaCostShard::Red),
            spell_cheap("Modal 4", ManaCostShard::Red),
            spell_cheap("Modal 5", ManaCostShard::Red),
        ]);
        let modal_ids: Vec<_> = state.players[0].hand.iter().copied().skip(2).collect();
        for modal in modal_ids {
            add_modal_back_face(
                &mut state,
                modal,
                vec![CoreType::Land],
                vec!["Mountain"],
                ManaCost::NoCost,
            );
        }
        let hand: Vec<_> = state.players[0].hand.iter().copied().collect();

        let score = KeepablesByLandCount.evaluate(
            &hand,
            &state,
            &features(),
            &plan(),
            TurnOrder::OnPlay,
            0,
        );

        assert!(matches!(
            score,
            MulliganScore::Score { ref reason, .. } if reason.kind == "hand_has_land_range"
        ));
    }

    #[test]
    fn lenient_mulligan_accepts_land_front_mdfc_spell_back() {
        // Face orientation is not a policy concern: a front-land MDFC with a
        // spell back face satisfies the post-mulligan land-and-spell floor.
        let mut state = setup_game(vec![
            land("Modal Land", "Island"),
            land("Island 1", "Island"),
            land("Island 2", "Island"),
            land("Island 3", "Island"),
            land("Island 4", "Island"),
        ]);
        let modal = state.players[0].hand[0];
        add_modal_back_face(
            &mut state,
            modal,
            vec![CoreType::Instant],
            Vec::new(),
            ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 0,
            },
        );
        let hand: Vec<_> = state.players[0].hand.iter().copied().collect();

        let score = KeepablesByLandCount.evaluate(
            &hand,
            &state,
            &features(),
            &plan(),
            TurnOrder::OnPlay,
            2,
        );

        assert!(matches!(
            score,
            MulliganScore::Score { ref reason, .. } if reason.kind == "hand_lenient_after_mulligans"
        ));
    }

    #[test]
    fn full_hand_no_lands_force_mulligan() {
        let state = setup_game(vec![
            spell_cheap("Bolt 1", ManaCostShard::Red),
            spell_cheap("Bolt 2", ManaCostShard::Red),
            spell_cheap("Bolt 3", ManaCostShard::Red),
            spell_cheap("Bolt 4", ManaCostShard::Red),
            spell_cheap("Bolt 5", ManaCostShard::Red),
            spell_cheap("Bolt 6", ManaCostShard::Red),
            spell_cheap("Bolt 7", ManaCostShard::Red),
        ]);
        let hand: Vec<_> = state.players[0].hand.iter().copied().collect();
        let score = KeepablesByLandCount.evaluate(
            &hand,
            &state,
            &features(),
            &plan(),
            TurnOrder::OnPlay,
            0,
        );
        assert!(matches!(score, MulliganScore::ForceMulligan { .. }));
    }

    #[test]
    fn full_hand_all_lands_force_mulligan() {
        let state = setup_game(vec![
            land("Mountain 1", "Mountain"),
            land("Mountain 2", "Mountain"),
            land("Mountain 3", "Mountain"),
            land("Mountain 4", "Mountain"),
            land("Mountain 5", "Mountain"),
            land("Mountain 6", "Mountain"),
            land("Mountain 7", "Mountain"),
        ]);
        let hand: Vec<_> = state.players[0].hand.iter().copied().collect();
        let score = KeepablesByLandCount.evaluate(
            &hand,
            &state,
            &features(),
            &plan(),
            TurnOrder::OnPlay,
            0,
        );
        assert!(matches!(score, MulliganScore::ForceMulligan { .. }));
    }

    #[test]
    fn full_hand_wrong_colors_force_mulligan() {
        // 3 Islands + 4 Red creatures — no Red mana available; 0 castable early.
        let state = setup_game(vec![
            land("Island 1", "Island"),
            land("Island 2", "Island"),
            land("Island 3", "Island"),
            spell_cheap("Bolt 1", ManaCostShard::Red),
            spell_cheap("Bolt 2", ManaCostShard::Red),
            spell_cheap("Bolt 3", ManaCostShard::Red),
            spell_cheap("Bolt 4", ManaCostShard::Red),
        ]);
        let hand: Vec<_> = state.players[0].hand.iter().copied().collect();
        let score = KeepablesByLandCount.evaluate(
            &hand,
            &state,
            &features(),
            &plan(),
            TurnOrder::OnPlay,
            0,
        );
        match score {
            MulliganScore::ForceMulligan { reason } => {
                assert_eq!(reason.kind, "hand_no_early_castable");
            }
            _ => panic!("expected ForceMulligan"),
        }
    }

    #[test]
    fn lenient_after_two_mulligans() {
        // 5-card hand at mulligans_taken == 2 → the lenient branch; hand size is
        // no longer consulted. 1 land + 4 spells — lenient accept.
        let state = setup_game(vec![
            land("Mountain", "Mountain"),
            spell_cheap("Bolt 1", ManaCostShard::Red),
            spell_cheap("Bolt 2", ManaCostShard::Red),
            spell_cheap("Bolt 3", ManaCostShard::Red),
            spell_cheap("Bolt 4", ManaCostShard::Red),
        ]);
        let hand: Vec<_> = state.players[0].hand.iter().copied().collect();
        let score = KeepablesByLandCount.evaluate(
            &hand,
            &state,
            &features(),
            &plan(),
            TurnOrder::OnPlay,
            2,
        );
        // mulligans_taken == 2 → the lenient branch, which accepts any hand
        // carrying at least one land and one spell regardless of size.
        match score {
            MulliganScore::Score { reason, .. } => {
                assert_eq!(reason.kind, "hand_lenient_after_mulligans");
            }
            _ => panic!("expected Score"),
        }
    }

    fn spell_costing(name: &str, color: ManaCostShard, generic: u32) -> HandCard {
        HandCard {
            name: name.to_string(),
            core_types: vec![CoreType::Creature],
            subtypes: Vec::new(),
            mana_cost: ManaCost::Cost {
                shards: vec![color],
                generic,
            },
        }
    }

    /// `lands` Mountains, `cheap` red one-drops, and red three-drops filling
    /// the rest of a seven-card hand.
    fn seven_card_hand(lands: usize, cheap: usize) -> GameState {
        let mut cards = Vec::new();
        for i in 0..lands {
            cards.push(land(&format!("Mountain {i}"), "Mountain"));
        }
        for i in 0..cheap {
            cards.push(spell_cheap(&format!("One Drop {i}"), ManaCostShard::Red));
        }
        for i in 0..(7 - lands - cheap) {
            cards.push(spell_costing(
                &format!("Three Drop {i}"),
                ManaCostShard::Red,
                2,
            ));
        }
        setup_game(cards)
    }

    fn evaluate(state: &GameState, turn_order: TurnOrder, mulligans_taken: u8) -> MulliganScore {
        let hand: Vec<_> = state.players[0].hand.iter().copied().collect();
        KeepablesByLandCount.evaluate(
            &hand,
            state,
            &features(),
            &plan(),
            turn_order,
            mulligans_taken,
        )
    }

    fn reason_kind(score: &MulliganScore) -> &'static str {
        match score {
            MulliganScore::ForceKeep { reason }
            | MulliganScore::ForceMulligan { reason }
            | MulliganScore::Score { reason, .. } => reason.kind,
        }
    }

    #[test]
    fn seven_card_one_lander_is_mulliganed_at_every_depth() {
        // A London redraw is always seven cards, so the land floor must hold at
        // every depth the card floor has not yet taken over: a one-land seven
        // stays one land after bottoming.
        let state = seven_card_hand(1, 6);
        for mulligans_taken in 0..=3 {
            for turn_order in [TurnOrder::OnPlay, TurnOrder::OnDraw] {
                let score = evaluate(&state, turn_order, mulligans_taken);
                assert!(
                    matches!(score, MulliganScore::ForceMulligan { .. }),
                    "one-lander must mulligan at depth {mulligans_taken} {turn_order:?}, got {score:?}"
                );
            }
        }
    }

    #[test]
    fn seven_card_two_lander_is_lenient_after_two_mulligans() {
        // Past two mulligans the curve check is waived; two lands is enough.
        let state = seven_card_hand(2, 0);
        let score = evaluate(&state, TurnOrder::OnPlay, 2);
        assert_eq!(reason_kind(&score), "hand_lenient_after_mulligans");
    }

    #[test]
    fn free_seven_two_lander_needs_cheap_plays_on_the_play() {
        for (cheap, keeps) in [(0, false), (1, false), (2, true), (5, true)] {
            let score = evaluate(&seven_card_hand(2, cheap), TurnOrder::OnPlay, 0);
            if keeps {
                assert_eq!(reason_kind(&score), "hand_has_land_range", "cheap={cheap}");
            } else {
                assert!(
                    matches!(
                        score,
                        MulliganScore::ForceMulligan { ref reason }
                            if reason.kind == "hand_two_lands_no_cheap_plays"
                    ),
                    "cheap={cheap}: expected two-land mulligan, got {score:?}"
                );
            }
        }
    }

    #[test]
    fn free_seven_two_lander_needs_one_cheap_play_on_the_draw() {
        let score = evaluate(&seven_card_hand(2, 0), TurnOrder::OnDraw, 0);
        assert_eq!(reason_kind(&score), "hand_two_lands_no_cheap_plays");
        let score = evaluate(&seven_card_hand(2, 1), TurnOrder::OnDraw, 0);
        assert_eq!(reason_kind(&score), "hand_has_land_range");
    }

    #[test]
    fn cheap_plays_must_be_castable_with_the_hands_colors() {
        // Two Islands and two red one-drops: the one-drops are cheap but not
        // castable, so the hand has no bridge to a third land. The blue
        // three-drops keep it clear of the no-early-castable check.
        let mut cards = vec![land("Island 1", "Island"), land("Island 2", "Island")];
        cards.push(spell_cheap("Red One Drop 1", ManaCostShard::Red));
        cards.push(spell_cheap("Red One Drop 2", ManaCostShard::Red));
        for i in 0..3 {
            cards.push(spell_costing(
                &format!("Blue Three Drop {i}"),
                ManaCostShard::Blue,
                2,
            ));
        }
        let state = setup_game(cards);
        let score = evaluate(&state, TurnOrder::OnPlay, 0);
        assert_eq!(reason_kind(&score), "hand_two_lands_no_cheap_plays");
    }

    #[test]
    fn three_landers_and_post_mulligan_two_landers_skip_the_cheap_play_check() {
        // Three lands: the curve check does not apply.
        let score = evaluate(&seven_card_hand(3, 0), TurnOrder::OnPlay, 0);
        assert_eq!(reason_kind(&score), "hand_has_land_range");
        // After one mulligan, two lands with only three-drops is kept.
        let score = evaluate(&seven_card_hand(2, 0), TurnOrder::OnPlay, 1);
        assert_eq!(reason_kind(&score), "hand_has_land_range");
    }
}
