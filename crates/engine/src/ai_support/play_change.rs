//! Whether a play did anything, for an AI that tries plays on copies of the game.
//!
//! The whole game is compared, through [`repetition_states_equal`], which names every
//! [`GameState`] field. Only what is set aside here by name goes unseen, so a field added later
//! counts as a change.

use crate::analysis::repetition_delta::{repetition_states_equal, Marks};
use crate::analysis::resource::HistoryReads;
use crate::types::ability::{
    AbilityDefinition, ReplacementDefinition, ResolvedAbility, TargetFilter, TriggerCondition,
    TriggerDefinition,
};
use crate::types::game_state::{GameState, TransientContinuousEffect};
use crate::types::player::PlayerId;

use crate::game::ability_scan::{
    ability_definition_history, ability_reads_projected_resource, replacement_definition_history,
    resolved_ability_history, target_filter_history, trigger_condition_reads_projected_resource,
    trigger_definition_history,
};
use crate::game::ability_utils::build_resolved_from_def;
use crate::game::game_object::GameObject;
use crate::game::object_reads::Reader;
use crate::game::restore_history_scan::game_object_reads;

macro_rules! copy_fields {
    ($to:expr, $from:expr; $($field:ident),* $(,)?) => {
        $( $to.$field = $from.$field.clone(); )*
    };
}

/// Whether `is` is the object `was`, tapped by `player` or used for a play since.
fn same_object(was: &GameObject, is: &GameObject, player: PlayerId) -> bool {
    if was == is {
        return true;
    }
    let mut rest = is.clone();
    // CR 400.7 + CR 613.7: identity and order, not what the object is.
    copy_fields!(rest, was; incarnation, timestamp, static_grant_timestamps);
    // Records of paying and of having dealt damage.
    copy_fields!(rest, was; mana_spent_to_activate, dealt_damage_kinds);
    if is.controller == player {
        rest.tapped = was.tapped;
    }
    *was == rest
}

/// Whether `a` and `b` hold the same objects, by [`same_object`].
pub fn same_objects(a: &GameState, b: &GameState, player: PlayerId) -> bool {
    a.objects.len() == b.objects.len()
        && (a.objects.iter())
            .all(|(id, was)| (b.objects.get(id)).is_some_and(|is| same_object(was, is, player)))
}

/// Whether an object of a player other than `player` has changed or gone from `before` to `after`.
pub fn reaches_others(before: &GameState, after: &GameState, player: PlayerId) -> bool {
    (before.objects.iter()).any(|(id, was)| {
        was.controller != player
            && !(after.objects.get(id)).is_some_and(|is| same_object(was, is, player))
    })
}

/// `state`, where a spell was cast with another X than in `like`, without what that alone changes:
/// its payment, and what grows with X whatever the spell takes out.
pub fn as_if_sized_like(state: &GameState, like: &GameState) -> GameState {
    let mut rest = state.clone();
    rest.objects.update_where(
        |id, is| like.objects.get(id).is_some_and(|was| was != is),
        |id, is| {
            let was = &like.objects[id];
            is.set_damage_marked(was.damage_marked(Reader::Outside));
            copy_fields!(is, was;
                cost_x_paid, mana_spent_to_cast_amount, colors_spent_to_cast,
                mana_spent_source_snapshots, cast_occurrence, spell_announcement,
            );
        },
    );
    copy_fields!(rest, like;
        spells_cast_this_turn_by_player, spells_cast_this_game_by_player,
        mana_spent_on_spells_this_turn, zone_changes_this_turn, lki_cache, lki_by_incarnation,
        departed_stack_spells, damage_batch_ledger,
    );
    // CR 104.3b: the rule asks for 0 life or less, so how far below 0 makes no difference.
    for (was, is) in std::iter::zip(&like.players, &mut rest.players) {
        if was.life <= 0 && is.life <= 0 {
            *is = was.clone();
        }
    }
    rest
}

/// Whether the play from `before` to `after` changed something: an object looks as in none of the
/// games in `seen`, a tapped permanent of `player`'s is untapped, or anything else differs that is
/// neither a cost `player` paid nor the record of the play.
pub fn play_changes_something(
    before: &GameState,
    after: &GameState,
    seen: &[&GameState],
    player: PlayerId,
) -> bool {
    let untapped = |id, is: &GameObject| {
        is.controller == player
            && !is.tapped
            && (before.objects.get(id)).is_some_and(|was| was.tapped)
    };
    before.battlefield != after.battlefield
        || (after.objects.iter()).any(|(id, is)| {
            untapped(id, is)
                || !(seen.iter().rev()).any(|game| {
                    (game.objects.get(id)).is_some_and(|was| same_object(was, is, player))
                })
        })
        || !same_but_for_objects(before, after, player)
}

/// Whether what `ability` does depends on a life total or another number of a player's.
pub fn effect_reads_players(ability: &ResolvedAbility) -> bool {
    // CR 701.12c + CR 701.12g: an exchange reads a life total by what it does.
    ability_reads_projected_resource(ability) || resolved_ability_history(ability).reads_life()
}

/// Whether `trigger` of `object` depends on such a number, but for a comparison it asks for.
pub fn trigger_reads_players(object: &GameObject, trigger: &TriggerDefinition) -> bool {
    let effect = (trigger.execute.as_deref())
        .map(|ability| build_resolved_from_def(ability, object.id, object.controller));
    effect.is_some_and(|ability| effect_reads_players(&ability))
        || trigger.condition.as_ref().is_some_and(|condition| {
            !matches!(condition, TriggerCondition::QuantityComparison { .. })
                && trigger_condition_reads_projected_resource(condition)
        })
}

/// Whether `ability` reads a life total or life lost anywhere: in what it does, its condition, its
/// cost, or when it may be used.
pub fn ability_reads_life(ability: &AbilityDefinition) -> bool {
    ability_definition_history(ability).reads_life()
}

/// [`ability_reads_life`] of a trigger.
pub fn trigger_reads_life(trigger: &TriggerDefinition) -> bool {
    trigger_definition_history(trigger).reads_life()
}

/// [`ability_reads_life`] of a replacement effect.
pub fn replacement_reads_life(replacement: &ReplacementDefinition) -> bool {
    replacement_definition_history(replacement, None).reads_life()
}

/// Whether what `filter` lets through depends on a life total or life lost.
pub fn filter_reads_life(filter: &TargetFilter) -> bool {
    target_filter_history(filter).reads_life()
}

/// [`ability_reads_life`] of anything on `object`.
pub fn object_reads_life(object: &GameObject) -> bool {
    game_object_reads(object, HistoryReads::reads_life)
}

/// The continuous effects of `of`, without those that affect the objects an effect of `by` does in
/// the same way: what such an effect adds (CR 611.2a), those objects show.
fn effects_of_its_own(of: &GameState, by: &GameState) -> Vec<TransientContinuousEffect> {
    let on_given_objects = |effect: &TransientContinuousEffect| {
        effect.fixed_affected_set.is_some()
            || matches!(effect.affected, TargetFilter::SpecificObject { .. })
    };
    let alike = |effect: &TransientContinuousEffect, other: &TransientContinuousEffect| {
        *effect
            == TransientContinuousEffect {
                id: effect.id,
                timestamp: effect.timestamp,
                ..other.clone()
            }
    };
    (of.transient_continuous_effects.iter())
        .filter(|effect| {
            !on_given_objects(effect)
                || !(by.transient_continuous_effects.iter()).any(|other| alike(effect, other))
        })
        .cloned()
        .collect()
}

/// Whether `a` and `b` are the same game but for their objects, what a play cost `player` and the
/// record of it.
pub fn same_but_for_objects(a: &GameState, b: &GameState, player: PlayerId) -> bool {
    let mut rest = b.clone();
    copy_fields!(rest, a; objects);
    // How many ids were given out changes nothing by itself.
    Marks::of(a).restore(&mut rest);
    // What was activated, tapped, spent and resolved to make the play.
    copy_fields!(rest, a;
        activated_abilities_this_turn, activated_abilities_this_game,
        departed_activated_abilities_this_turn, departed_activated_abilities_this_game,
        abilities_activated_this_turn_by_player, departed_activated_abilities,
        ability_resolutions_this_turn, object_tap_count_this_turn, lands_tapped_for_mana,
        triggered_abilities_added_mana_this_turn, stack_paid_facts,
        trigger_fire_counts_this_turn, tracked_object_sets, loop_decision_tally,
    );
    // Damage shows where it was dealt: marks, life, counters.
    copy_fields!(rest, a;
        damage_dealt_this_turn, player_damage_history, objects_that_dealt_damage,
    );
    if effects_of_its_own(a, b) == effects_of_its_own(b, a) {
        copy_fields!(rest, a; transient_continuous_effects);
    }
    for (was, is) in std::iter::zip(&a.players, &mut rest.players) {
        if was.id == player {
            copy_fields!(is, was; mana_pool);
        }
        // CR 119.4: its own life may be a cost.
        if was.id == player && is.life <= was.life {
            copy_fields!(is, was; life, life_lost_this_turn);
        }
    }
    repetition_states_equal(&a.normalize_for_loop(), &rest.normalize_for_loop())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::effects::attach::attach_to;
    use crate::game::engine::apply_as_current_for_simulation;
    use crate::game::layers::flush_layers;
    use crate::game::scenario::{GameRunner, GameScenario, P0, P1};
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::game::stack::settle_play;
    use crate::test_support::shared_card_db;
    use crate::types::ability::{
        AbilityKind, DoubleTarget, Effect, QuantityExpr, TargetRef, XModification,
    };
    use crate::types::actions::GameAction;
    use crate::types::game_state::{CastPaymentMode, WaitingFor};
    use crate::types::identifiers::ObjectId;
    use crate::types::phase::Phase;
    use crate::types::triggers::TriggerMode;
    use crate::types::zones::Zone;

    /// P0's main phase with `mine` and eight Islands in play, `theirs` opposite and `hand` in hand.
    fn board(mine: &[&str], theirs: &[&str], hand: &[&str]) -> GameRunner {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        for (player, cards, zone) in [
            (P0, mine, Zone::Battlefield),
            (P0, &["Island"; 8], Zone::Battlefield),
            (P1, theirs, Zone::Battlefield),
            (P0, hand, Zone::Hand),
            (P0, &["Island"; 5], Zone::Library),
        ] {
            for card in cards {
                scenario.add_real_card(player, card, zone, shared_card_db());
            }
        }
        scenario.build()
    }

    fn id_of(run: &GameRunner, name: &str) -> ObjectId {
        let mut objects = run.state().objects.values();
        let found = objects.find(|object| object.name == name);
        found.expect("a card of that name").id
    }

    /// Whether activating `source`, at `target` if it asks for one, changes something.
    fn activation_changes_something(run: &mut GameRunner, source: &str, target: &str) -> bool {
        let source_id = id_of(run, source);
        let target = TargetRef::Object(id_of(run, target));
        let ability_index = (run.state().objects[&source_id].abilities.iter())
            .position(|ability| ability.kind == AbilityKind::Activated)
            .expect("an activated ability");
        let before = run.state().clone();
        let state = run.state_mut();
        let mut next = GameAction::ActivateAbility {
            source_id,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        };
        loop {
            apply_as_current_for_simulation(state, next).expect("a legal action");
            next = match &state.waiting_for {
                WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                    target: Some(target.clone()),
                },
                _ if state.stack.is_empty() => break,
                _ => GameAction::PassPriority,
            };
        }
        settle_play(state);
        play_changes_something(&before, state, &[&before], P0)
    }

    #[test]
    fn a_play_is_a_change_only_beside_its_cost_and_record() {
        let mut run = board(
            &["Leonin Scimitar", "Grizzly Bears", "Runeclaw Bear"],
            &[],
            &[],
        );
        let (scimitar, bears) = (id_of(&run, "Leonin Scimitar"), id_of(&run, "Grizzly Bears"));
        attach_to(run.state_mut(), scimitar, bears);
        flush_layers(run.state_mut());
        // CR 701.3b: attaching it where it is does nothing.
        for (target, changes) in [("Grizzly Bears", false), ("Runeclaw Bear", true)] {
            assert_eq!(
                activation_changes_something(&mut run, "Leonin Scimitar", target),
                changes,
                "equipping {target}"
            );
        }

        // Its prevention shield shows on no permanent.
        let mut run = board(&["Al-abara's Carpet"], &[], &[]);
        assert!(activation_changes_something(
            &mut run,
            "Al-abara's Carpet",
            "Island"
        ));
    }

    /// CR 700.13: tapping an opponent's tapped creature is a crime and nothing else, and only the
    /// first crime of a turn is something new.
    #[test]
    fn the_first_crime_of_a_turn_is_a_change() {
        let mut run = board(&["Dauntless River Marshal"], &["Grizzly Bears"], &[]);
        let bears = id_of(&run, "Grizzly Bears");
        run.state_mut().objects.get_mut(&bears).unwrap().tapped = true;
        for (crime, changes) in [("first", true), ("second", false)] {
            assert_eq!(
                activation_changes_something(&mut run, "Dauntless River Marshal", "Grizzly Bears"),
                changes,
                "the {crime} crime"
            );
        }
    }

    #[test]
    fn an_own_permanent_untapped_is_a_change_and_one_tapped_is_a_cost() {
        let ready = board(&["Grizzly Bears"], &[], &[]);
        let mut tapped = ready.state().clone();
        let bears = id_of(&ready, "Grizzly Bears");
        tapped.objects.get_mut(&bears).unwrap().tapped = true;
        let ready = ready.state();
        let changes = |before, after| play_changes_something(before, after, &[before], P0);
        assert_eq!(
            [changes(&tapped, ready), changes(ready, &tapped)],
            [true, false]
        );
    }

    #[test]
    fn a_card_reads_life_when_any_of_its_text_does() {
        let readers = [
            "Mirror Universe",
            "Scourge of the Throne",
            "Cecil, Dark Knight",
            "Avatar of Hope",
            "Death's Shadow",
            "Abandoned Campground",
        ];
        let others = ["Lotus Cobra", "Serra Angel", "Murasa Ranger"];
        let run = board(&[], &[], &[&readers[..], &others].concat());
        let reads = |name: &&str| object_reads_life(&run.state().objects[&id_of(&run, name)]);
        assert_eq!(readers.each_ref().map(reads), [true; 6]);
        assert_eq!(others.each_ref().map(reads), [false; 3]);
    }

    #[test]
    fn life_is_read_by_an_effect_or_a_condition_and_not_by_a_scan_that_gives_up() {
        let reads =
            |effect| ability_reads_life(&AbilityDefinition::new(AbilityKind::Spell, effect));
        let double = |target_kind| Effect::Double {
            target_kind,
            target: TargetFilter::Controller,
        };
        // CR 119.5: the new total is the same at any life, unless its amount reads one.
        assert!(!reads(Effect::SetLifeTotal {
            target: TargetFilter::Controller,
            amount: QuantityExpr::Fixed { value: 10 },
        }));
        // "Each player's life total becomes the lowest life total among all players."
        let run = board(&[], &[], &["Repay in Kind"]);
        let repay = &run.state().objects[&id_of(&run, "Repay in Kind")];
        assert!(ability_reads_life(&repay.abilities[0]));
        assert!(reads(double(DoubleTarget::LifeTotal)));
        assert!(!reads(double(DoubleTarget::Counters {
            counter_type: None
        })));
        assert!(!reads(Effect::ModifyAnnouncedX {
            modification: XModification::DOUBLE,
        }));

        let mut trigger = TriggerDefinition::new(TriggerMode::Phase);
        assert!(!trigger_reads_life(&trigger));
        trigger.condition = Some(TriggerCondition::LostLifeLastTurn);
        assert!(trigger_reads_life(&trigger));
    }

    /// CR 400.7: the card in the graveyard is a new object, and what its resolution counted is
    /// done with.
    #[test]
    fn a_settled_play_leaves_no_trace_of_its_payment_or_its_instructions() {
        let mut run = board(&[], &[], &["Reach Through Mists"]);
        let spell = id_of(&run, "Reach Through Mists");
        run.cast(spell).resolve();
        assert!(run.state().objects[&spell].has_cast_payment_stamps());
        assert!(!run.state().player_actions_this_way.is_empty());
        settle_play(run.state_mut());
        let state = run.state();
        assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
        assert!(!state.objects[&spell].has_cast_payment_stamps());
        assert!(state.player_actions_this_way.is_empty());
    }
}
