use crate::types::ability::{
    Effect, EffectError, EffectKind, FilterProp, GameRestriction, PossessionAxis,
    ProhibitedActivity, ResolvedAbility, RestrictionExpiry, TargetFilter,
};
use crate::types::events::GameEvent;
use crate::types::game_state::GameState;

/// CR 614.16: Add a game-level restriction to the game state.
/// The restriction modifies how rules are applied (e.g., disabling damage prevention).
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    if let Effect::AddRestriction { restriction } = &ability.effect {
        for mut restriction in expand_per_opponent_next_turn(state, restriction.clone(), ability) {
            // A granted-turn anaphor with no singular grant installs nothing
            // (CR 608.2c): skip the push rather than install a placeholder.
            if !fill_runtime_fields(state, &mut restriction, ability) {
                continue;
            }
            state.restrictions.push(restriction);
        }
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::AddRestriction,
            source_id: ability.source_id,
            subject: None,
        });
        Ok(())
    } else {
        Err(EffectError::MissingParam(
            "AddRestriction restriction".to_string(),
        ))
    }
}

/// CR 500.7 + CR 514.2 + CR 109.5: Fan out an "each opponent can't … during that
/// player's next turn" prohibition (Sphinx's Decree, Azor) into one
/// `SpecificPlayer` restriction per opponent, each anchored on that opponent's
/// OWN next turn.
///
/// A single `OpponentsOfSourceController` restriction carrying the pre-armed
/// `UntilEndOfNextTurnOf` marker cannot express this: `fill_runtime_fields` has
/// no single restricted player to anchor on, so it falls back to the controller,
/// and a controller-anchored marker stays dormant through every opponent's turn
/// (`casting.rs` skips a still-pre-armed `UntilEndOfNextTurnOf`) and only arms on
/// the controller's own next turn — when no opponent has a turn — so the ban
/// never takes force. Splitting per opponent lets each marker arm at the start
/// of its own player's turn (`turns.rs::begin_next_turn`).
///
/// Only the `OpponentsOfSourceController` + next-turn combination is fanned out;
/// every other shape passes through as a single-element vec.
fn expand_per_opponent_next_turn(
    state: &GameState,
    restriction: GameRestriction,
    ability: &ResolvedAbility,
) -> Vec<GameRestriction> {
    use crate::types::ability::{Duration, PlayerScope, RestrictionPlayerScope};

    let is_next_turn = matches!(
        ability.duration,
        Some(Duration::UntilEndOfNextTurnOf {
            player: PlayerScope::Controller,
        })
    );
    if is_next_turn {
        if let GameRestriction::ProhibitActivity {
            affected_players: RestrictionPlayerScope::OpponentsOfSourceController,
            ..
        } = &restriction
        {
            let opponents = crate::game::players::opponents(state, ability.controller);
            if !opponents.is_empty() {
                return opponents
                    .into_iter()
                    .map(|opponent| {
                        let mut per_opponent = restriction.clone();
                        if let GameRestriction::ProhibitActivity {
                            affected_players, ..
                        } = &mut per_opponent
                        {
                            *affected_players = RestrictionPlayerScope::SpecificPlayer(opponent);
                        }
                        per_opponent
                    })
                    .collect();
            }
        }
    }
    vec![restriction]
}

/// Fill runtime-bound fields of a restriction using the resolving ability context.
///
/// Returns `false` when the restriction's anaphor has no valid antecedent and
/// therefore must not be installed at all (`resolve` skips the push).
fn fill_runtime_fields(
    state: &GameState,
    restriction: &mut GameRestriction,
    ability: &ResolvedAbility,
) -> bool {
    // CR 109.5: "you" in a triggered ability remains the controller when it
    // triggered, even if the source later changes controller or leaves play.
    let original_controller = ability.original_controller.unwrap_or(ability.controller);

    match restriction {
        GameRestriction::DamagePreventionDisabled { source, .. }
        | GameRestriction::ProhibitActivity { source, .. }
        | GameRestriction::CantEnterBattlefieldFrom { source, .. } => {
            *source = ability.source_id;
        }
    }

    // CR 201.2a + CR 608.2h: capture the target's names while the resolving
    // ability still carries its last known information.
    if let GameRestriction::ProhibitActivity {
        activity:
            ProhibitedActivity::CastSpells {
                spell_filter: Some(TargetFilter::Typed(filter)),
            },
        ..
    } = restriction
    {
        for prop in &mut filter.properties {
            if matches!(prop, FilterProp::SameNameAsParentTarget) {
                if let Some(mut names) = crate::game::filter::parent_target_names(state, ability) {
                    *prop = match names.as_mut_slice() {
                        [name] => FilterProp::Named {
                            name: std::mem::take(name),
                        },
                        _ => FilterProp::AnyOf {
                            props: names
                                .into_iter()
                                .map(|name| FilterProp::Named { name })
                                .collect(),
                        },
                    };
                }
            }
        }
    }

    let resolved_target_player = ability.target_player();

    match restriction {
        GameRestriction::ProhibitActivity {
            affected_players, ..
        } => {
            use crate::types::ability::RestrictionPlayerScope;
            match affected_players {
                RestrictionPlayerScope::TargetedPlayer => {
                    *affected_players =
                        RestrictionPlayerScope::SpecificPlayer(resolved_target_player);
                }
                // CR 608.2c + CR 102.1: "that player" / "they" reuses the parent
                // instruction's player — a declared player target, or else the
                // trigger's scoped player (a phase trigger's active player, as in
                // Peace in Our Time, where the draw is untargeted).
                RestrictionPlayerScope::ParentTargetedPlayer => {
                    let parent_player = ability
                        .targets
                        .iter()
                        .find_map(|t| match t {
                            crate::types::ability::TargetRef::Player(pid) => Some(*pid),
                            crate::types::ability::TargetRef::Object(_) => None,
                        })
                        .or(ability.scoped_player)
                        .unwrap_or(resolved_target_player);
                    *affected_players = RestrictionPlayerScope::SpecificPlayer(parent_player);
                }
                // CR 508.5 / CR 508.5a: capture the defending player as the
                // restriction is created — they are fixed once attackers are
                // declared (Xantid Swarm's "defending player can't cast spells").
                // The attacker's current relation answers first (a reselected
                // attack's new player, or the one recorded when it was removed
                // from combat; CR 508.5), then the trigger event.
                RestrictionPlayerScope::DefendingPlayer => {
                    if let Some(defender) = crate::game::combat::ability_defending_player(
                        state,
                        ability,
                        crate::types::ability::AttackRelationReading::Current,
                    )
                    .or_else(|| {
                        super::myriad::defending_player_from_attack_event(
                            state.current_trigger_event.as_ref(),
                            ability.source_id,
                        )
                    }) {
                        *affected_players = RestrictionPlayerScope::SpecificPlayer(defender);
                    }
                }
                // CR 109.5 + CR 118.12: lower the per-iteration scoped player
                // ("each opponent who does …" — The Second Doctor, City Hall) to
                // a concrete id so the "during their next turn" expiry block below
                // reads it as a `SpecificPlayer` and anchors on the restricted
                // opponent, not the controller.
                RestrictionPlayerScope::ScopedPlayer => {
                    *affected_players = RestrictionPlayerScope::SpecificPlayer(
                        ability.scoped_player.unwrap_or(ability.controller),
                    );
                }
                // CR 108.3 + CR 109.4 + CR 608.2h: resolve the possessor even
                // after the preceding instruction moved the object to another zone.
                RestrictionPlayerScope::ParentObjectTarget { possession } => {
                    let player = match possession {
                        PossessionAxis::Controller => {
                            crate::game::ability_utils::parent_target_controller(ability, state)
                        }
                        PossessionAxis::Owner => {
                            crate::game::ability_utils::parent_target_owner(ability, state)
                        }
                    };
                    if let Some(player) = player {
                        *affected_players = RestrictionPlayerScope::SpecificPlayer(player);
                    }
                }
                // CR 109.5 + CR 611.2a: `SourceController` (the "you" in "you
                // can't cast additional spells this turn" — Conduit of Worlds)
                // comes from the resolution of an ACTIVATED ability, so "you" is
                // the player who activated it (CR 109.5), fixed at resolution. The
                // resulting rules-modifying continuous effect lasts until end of
                // turn (CR 611.2a), a source-independent turn-based duration: it
                // must keep affecting the original activator even if the source
                // later changes controller or leaves play. Lower to
                // `SpecificPlayer` now to lock that player, exactly like the other
                // affected-player scopes above.
                RestrictionPlayerScope::SourceController => {
                    *affected_players = RestrictionPlayerScope::SpecificPlayer(original_controller);
                }
                RestrictionPlayerScope::AllPlayers
                | RestrictionPlayerScope::SpecificPlayer(_)
                | RestrictionPlayerScope::OpponentsOfSourceController => {}
            }
        }
        // CantEnterBattlefieldFrom has no acting-player scope (it prohibits an
        // object zone transition, CR 614.1d), so there is nothing to lower here.
        GameRestriction::DamagePreventionDisabled { .. }
        | GameRestriction::CantEnterBattlefieldFrom { .. } => {}
    }

    if let GameRestriction::ProhibitActivity {
        activity:
            ProhibitedActivity::Attack {
                protected_player,
                protected_scope,
                ..
            },
        ..
    } = restriction
    {
        // CR 109.5 + CR 608.2c: scope-SELECTION for the protected player. The
        // legacy contract (`protected_scope: None` — every shipped user)
        // snapshots the resolving ability's controller for the
        // controller-relative "you" in the attack restriction. A targeted
        // scope instead snapshots the spell/ability's already-chosen player
        // target (Call for Aid's "that player" anaphor reuses the declared
        // target slot without declaring a second one).
        use crate::types::ability::RestrictionPlayerScope;
        match protected_scope {
            Some(
                RestrictionPlayerScope::ParentTargetedPlayer
                | RestrictionPlayerScope::TargetedPlayer,
            ) => {
                *protected_player = Some(resolved_target_player);
            }
            // CR 508.5: same capture as the affected-player lowering
            // above; an unresolvable defender falls back to the
            // installer (fail-closed toward "you").
            Some(RestrictionPlayerScope::DefendingPlayer) => {
                *protected_player = Some(
                    crate::game::combat::ability_defending_player(
                        state,
                        ability,
                        crate::types::ability::AttackRelationReading::Current,
                    )
                    .or_else(|| {
                        super::myriad::defending_player_from_attack_event(
                            state.current_trigger_event.as_ref(),
                            ability.source_id,
                        )
                    })
                    .unwrap_or(original_controller),
                );
            }
            // CR 109.5 + CR 118.12: the per-iteration scoped player, as
            // in the affected-player lowering above.
            Some(RestrictionPlayerScope::ScopedPlayer) => {
                *protected_player = Some(ability.scoped_player.unwrap_or(original_controller));
            }
            Some(RestrictionPlayerScope::ParentObjectTarget {
                possession: PossessionAxis::Owner,
            }) => {
                *protected_player = crate::game::ability_utils::parent_target_owner(ability, state);
            }
            // No producer emits an explicit protected player today; an
            // explicit id wins if one ever does.
            Some(RestrictionPlayerScope::SpecificPlayer(player)) => {
                *protected_player = Some(*player);
            }
            // Controller-relative "you" (None, SourceController) and the
            // multi-player scopes no producer emits as a protected
            // player (AllPlayers, OpponentsOfSourceController,
            // ParentObjectTarget with Controller): the installer. A protected
            // player must resolve to a single id, so unlisted scopes
            // collapse here rather than leaving the field empty.
            None
            | Some(RestrictionPlayerScope::SourceController)
            | Some(RestrictionPlayerScope::ParentObjectTarget {
                possession: PossessionAxis::Controller,
            })
            | Some(RestrictionPlayerScope::AllPlayers)
            | Some(RestrictionPlayerScope::OpponentsOfSourceController) => {
                *protected_player = Some(original_controller);
            }
        }
    }

    match restriction {
        GameRestriction::ProhibitActivity {
            expiry,
            affected_players,
            ..
        } => {
            use crate::types::ability::{Duration, PlayerScope, RestrictionPlayerScope};
            // CR 109.5 + CR 514.2: when the restriction targets a specific player
            // ("that player can't attack …"), a "during their next turn" duration
            // must expire at the RESTRICTED player's next turn — not the grant
            // controller's. The affected-player resolution above already lowered a
            // `TargetedPlayer`/`ParentTargetedPlayer` scope to `SpecificPlayer(p)`,
            // so read that resolved player here (Willie Lumpkin).
            // CR 109.5: this block only anchors "during their next turn"-style
            // expiries on the RESTRICTED player. `SourceController` is lowered to
            // `SpecificPlayer(original_controller)` by the affected-player
            // resolution above (Conduit of Worlds' "you"), so it is read here via
            // the `SpecificPlayer` arm — a future `SourceController` restriction
            // carrying a next-turn duration correctly anchors on the activator
            // with no special-casing.
            let restricted_player = match affected_players {
                RestrictionPlayerScope::SpecificPlayer(p) => Some(*p),
                _ => None,
            };
            match ability.duration.as_ref() {
                // CR 514.2 + CR 611.2a: "until your next turn" expires at the
                // *beginning* of the controller's next turn.
                Some(Duration::UntilNextTurnOf {
                    player: PlayerScope::Controller,
                }) => {
                    *expiry = RestrictionExpiry::UntilPlayerNextTurn {
                        player: original_controller,
                    };
                }
                // CR 514.2 + CR 500.7: "during [the controller's] next turn …"
                // (Sphinx's Decree, Azor, Willie Lumpkin) persists through that
                // entire turn and expires at its cleanup. Lower to the
                // pre-armed `UntilEndOfNextTurnOf` marker, which the start of
                // that player's next turn converts to `EndOfTurn`
                // (`turns.rs::begin_next_turn`) so the existing cleanup prune
                // ends it at THAT turn's cleanup.
                Some(Duration::UntilEndOfNextTurnOf {
                    player: PlayerScope::Controller,
                }) => {
                    *expiry = RestrictionExpiry::UntilEndOfNextTurnOf {
                        // CR 109.5 + CR 514.2: a player-targeted prohibition
                        // ("during their next turn") anchors on the restricted
                        // player; fall back to the controller for grants with no
                        // resolved specific player.
                        player: restricted_player.unwrap_or(original_controller),
                    };
                }
                // CR 608.2c + CR 500.7: "that turn" names the extra turn the
                // preceding instruction of this resolution granted
                // (`last_granted_extra_turn_ids`, populated by
                // `ExtraTurn::resolve` in printed order). No grant (no
                // recipient, a count of zero) leaves no antecedent, and the
                // anaphor is singular, so several grants are not a reading
                // either; both install nothing (fail-closed), exactly like
                // `effects::effect::bind_transient_effect`.
                Some(Duration::UntilEndOfGrantedTurn { .. }) => {
                    let [granted] = state.last_granted_extra_turn_ids.as_slice() else {
                        return false;
                    };
                    *expiry = RestrictionExpiry::UntilEndOfGrantedTurn { turn: *granted };
                }
                _ => {}
            }
        }
        // CR 611.2a: the parser hardcodes `EndOfTurn` ("this turn") for
        // CantEnterBattlefieldFrom, so there is no duration to lower — same as
        // DamagePreventionDisabled.
        GameRestriction::DamagePreventionDisabled { .. }
        | GameRestriction::CantEnterBattlefieldFrom { .. } => {}
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ability::{
        Duration, GameRestriction, ProhibitedActivity, RestrictionExpiry, RestrictionPlayerScope,
        TargetRef,
    };
    use crate::types::identifiers::ObjectId;
    use crate::types::player::PlayerId;
    use crate::types::zones::Zone;

    #[test]
    fn restriction_add_restriction_pushes_to_state() {
        let mut state = GameState::new_two_player(42);
        assert!(state.restrictions.is_empty());

        let ability = ResolvedAbility::new(
            Effect::AddRestriction {
                restriction: GameRestriction::DamagePreventionDisabled {
                    source: ObjectId(0), // placeholder
                    expiry: RestrictionExpiry::EndOfTurn,
                    scope: None,
                },
            },
            vec![],
            ObjectId(5),
            PlayerId(0),
        );

        let mut events = Vec::new();
        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_ok());
        assert_eq!(state.restrictions.len(), 1);

        // Source should be filled from ability.source_id
        assert!(matches!(
            &state.restrictions[0],
            GameRestriction::DamagePreventionDisabled {
                source: ObjectId(5),
                ..
            }
        ));

        // Should emit EffectResolved event
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::EffectResolved {
                kind: EffectKind::AddRestriction,
                ..
            }
        )));
    }

    #[test]
    fn cast_only_from_zones_uses_controllers_next_turn_for_expiry() {
        let mut state = GameState::new_two_player(42);

        let ability = ResolvedAbility::new(
            Effect::AddRestriction {
                restriction: GameRestriction::ProhibitActivity {
                    source: ObjectId(0),
                    affected_players: RestrictionPlayerScope::OpponentsOfSourceController,
                    expiry: RestrictionExpiry::EndOfTurn,
                    activity: ProhibitedActivity::CastOnlyFromZones {
                        allowed_zones: vec![Zone::Hand],
                    },
                },
            },
            vec![],
            ObjectId(9),
            PlayerId(1),
        )
        .duration(Duration::UntilNextTurnOf {
            player: crate::types::ability::PlayerScope::Controller,
        });

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(matches!(
            &state.restrictions[0],
            GameRestriction::ProhibitActivity {
                source: ObjectId(9),
                affected_players: RestrictionPlayerScope::OpponentsOfSourceController,
                expiry: RestrictionExpiry::UntilPlayerNextTurn { player: PlayerId(1) },
                activity: ProhibitedActivity::CastOnlyFromZones { allowed_zones },
            } if allowed_zones == &vec![Zone::Hand]
        ));
    }

    #[test]
    fn targeted_player_scope_is_resolved_on_restrictions() {
        let mut state = GameState::new_two_player(42);

        let ability = ResolvedAbility::new(
            Effect::AddRestriction {
                restriction: GameRestriction::ProhibitActivity {
                    source: ObjectId(0),
                    affected_players: RestrictionPlayerScope::TargetedPlayer,
                    expiry: RestrictionExpiry::EndOfTurn,
                    activity: ProhibitedActivity::ActivateAbilities {
                        exemption: crate::types::statics::ActivationExemption::ManaAbilities,
                        only_tag: None,
                    },
                },
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(7),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(matches!(
            &state.restrictions[0],
            GameRestriction::ProhibitActivity {
                source: ObjectId(7),
                affected_players: RestrictionPlayerScope::SpecificPlayer(PlayerId(1)),
                activity: ProhibitedActivity::ActivateAbilities { .. },
                ..
            }
        ));
    }

    #[test]
    fn parent_targeted_player_scope_is_resolved_from_inherited_target() {
        let mut state = GameState::new_two_player(42);

        let ability = ResolvedAbility::new(
            Effect::AddRestriction {
                restriction: GameRestriction::ProhibitActivity {
                    source: ObjectId(0),
                    affected_players: RestrictionPlayerScope::ParentTargetedPlayer,
                    expiry: RestrictionExpiry::EndOfTurn,
                    activity: ProhibitedActivity::ActivateAbilities {
                        exemption: crate::types::statics::ActivationExemption::ManaAbilities,
                        only_tag: None,
                    },
                },
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(7),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(matches!(
            &state.restrictions[0],
            GameRestriction::ProhibitActivity {
                source: ObjectId(7),
                affected_players: RestrictionPlayerScope::SpecificPlayer(PlayerId(1)),
                activity: ProhibitedActivity::ActivateAbilities { .. },
                ..
            }
        ));
    }

    /// CR 109.4 + CR 608.2h: Render Silent — "its controller" (the controller of
    /// the parent object target, the countered spell) lowers to the object's
    /// controller. The parent Counter target is inherited onto the sub-ability, so
    /// the restriction's `ParentObjectTargetController` scope resolves via
    /// `parent_target_controller` to that object's controller (PlayerId(1)), NOT
    /// the ability controller (PlayerId(0)).
    #[test]
    fn parent_object_target_controller_resolves_to_object_controller() {
        use crate::game::zones::create_object;
        let mut state = GameState::new_two_player(42);

        // The countered spell has landed in a graveyard (CR 701.6a) controlled by
        // PlayerId(1); create_object leaves controller == owner, which is the
        // last-known controller of the countered spell.
        let spell_obj = create_object(
            &mut state,
            crate::types::identifiers::CardId(1),
            PlayerId(1),
            "Some Spell".to_string(),
            Zone::Graveyard,
        );

        let ability = ResolvedAbility::new(
            Effect::AddRestriction {
                restriction: GameRestriction::ProhibitActivity {
                    source: ObjectId(0),
                    affected_players: RestrictionPlayerScope::ParentObjectTarget {
                        possession: PossessionAxis::Controller,
                    },
                    expiry: RestrictionExpiry::EndOfTurn,
                    activity: ProhibitedActivity::CastSpells { spell_filter: None },
                },
            },
            // The Counter's object target inherited onto the restriction sub-ability.
            vec![TargetRef::Object(spell_obj)],
            ObjectId(7),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            matches!(
                &state.restrictions[0],
                GameRestriction::ProhibitActivity {
                    source: ObjectId(7),
                    affected_players: RestrictionPlayerScope::SpecificPlayer(PlayerId(1)),
                    activity: ProhibitedActivity::CastSpells { spell_filter: None },
                    ..
                }
            ),
            "got {:?}",
            state.restrictions[0]
        );
    }

    /// CR 109.4: hostile — a `ParentObjectTargetController` restriction with no
    /// parent object target cannot resolve its referent, so it stays unresolved
    /// (fail-closed: enforcement then restricts no one) rather than defaulting to
    /// the ability controller.
    #[test]
    fn parent_object_target_controller_unresolved_without_object_target() {
        let mut state = GameState::new_two_player(42);

        let ability = ResolvedAbility::new(
            Effect::AddRestriction {
                restriction: GameRestriction::ProhibitActivity {
                    source: ObjectId(0),
                    affected_players: RestrictionPlayerScope::ParentObjectTarget {
                        possession: PossessionAxis::Controller,
                    },
                    expiry: RestrictionExpiry::EndOfTurn,
                    activity: ProhibitedActivity::CastSpells { spell_filter: None },
                },
            },
            vec![],
            ObjectId(7),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            matches!(
                &state.restrictions[0],
                GameRestriction::ProhibitActivity {
                    affected_players: RestrictionPlayerScope::ParentObjectTarget {
                        possession: PossessionAxis::Controller
                    },
                    ..
                }
            ),
            "got {:?}",
            state.restrictions[0]
        );
    }

    /// CR 109.5 + CR 514.2 + CR 500.7: The Second Doctor / City Hall — the
    /// per-iteration `ScopedPlayer` restriction resolves to the scoped opponent,
    /// and a "during their next turn" duration anchors its expiry on THAT
    /// opponent (the restricted player), not on the ability controller.
    #[test]
    fn scoped_player_scope_resolves_and_anchors_next_turn_on_scoped_player() {
        use crate::types::triggers::AttackTargetFilter;
        let mut state = GameState::new_two_player(42);

        let mut ability = ResolvedAbility::new(
            Effect::AddRestriction {
                restriction: GameRestriction::ProhibitActivity {
                    source: ObjectId(0),
                    affected_players: RestrictionPlayerScope::ScopedPlayer,
                    expiry: RestrictionExpiry::EndOfTurn,
                    activity: ProhibitedActivity::Attack {
                        defended: Some(AttackTargetFilter::PlayerOrPermanents),
                        protected_player: None,
                        protected_scope: None,
                    },
                },
            },
            vec![],
            ObjectId(7),
            PlayerId(0),
        )
        .duration(Duration::UntilEndOfNextTurnOf {
            player: crate::types::ability::PlayerScope::Controller,
        });
        // The per-player iteration bound the scoped player to the opponent.
        ability.scoped_player = Some(PlayerId(1));

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(matches!(
            &state.restrictions[0],
            GameRestriction::ProhibitActivity {
                source: ObjectId(7),
                affected_players: RestrictionPlayerScope::SpecificPlayer(PlayerId(1)),
                // CR 109.5: the "during their next turn" expiry anchors on the
                // restricted (scoped) opponent, not the controller (PlayerId(0)).
                expiry: RestrictionExpiry::UntilEndOfNextTurnOf {
                    player: PlayerId(1)
                },
                activity: ProhibitedActivity::Attack {
                    defended: Some(AttackTargetFilter::PlayerOrPermanents),
                    protected_player: Some(PlayerId(0)),
                    protected_scope: None,
                },
            }
        ));
    }

    /// CR 109.5: a `ScopedPlayer` restriction with no bound `scoped_player`
    /// falls back to the controller — the same defensive fallback the parser
    /// lowering relies on (`scoped_player.unwrap_or(controller)`).
    #[test]
    fn scoped_player_scope_falls_back_to_controller_when_unbound() {
        use crate::types::triggers::AttackTargetFilter;
        let mut state = GameState::new_two_player(42);

        let ability = ResolvedAbility::new(
            Effect::AddRestriction {
                restriction: GameRestriction::ProhibitActivity {
                    source: ObjectId(0),
                    affected_players: RestrictionPlayerScope::ScopedPlayer,
                    expiry: RestrictionExpiry::EndOfTurn,
                    activity: ProhibitedActivity::Attack {
                        defended: Some(AttackTargetFilter::Player),
                        protected_player: None,
                        protected_scope: None,
                    },
                },
            },
            vec![],
            ObjectId(7),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(matches!(
            &state.restrictions[0],
            GameRestriction::ProhibitActivity {
                affected_players: RestrictionPlayerScope::SpecificPlayer(PlayerId(0)),
                ..
            }
        ));
    }

    /// CR 109.5: an Advokist-style per-player restriction preserves
    /// the trigger controller for both "you" and "your next turn", while its
    /// affected player remains the accepting scoped player.
    #[test]
    fn attack_restriction_snapshots_original_controller_without_rebinding_scoped_player() {
        use crate::types::triggers::AttackTargetFilter;

        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 3, 42);
        let mut ability = ResolvedAbility::new(
            Effect::AddRestriction {
                restriction: GameRestriction::ProhibitActivity {
                    source: ObjectId(0),
                    affected_players: RestrictionPlayerScope::ScopedPlayer,
                    expiry: RestrictionExpiry::EndOfTurn,
                    activity: ProhibitedActivity::Attack {
                        defended: Some(AttackTargetFilter::PlayerOrPlaneswalker),
                        protected_player: None,
                        protected_scope: None,
                    },
                },
            },
            vec![],
            ObjectId(7),
            PlayerId(1), // rebound current player for this each-player iteration
        )
        .duration(Duration::UntilNextTurnOf {
            player: crate::types::ability::PlayerScope::Controller,
        });
        ability.original_controller = Some(PlayerId(0));
        ability.scoped_player = Some(PlayerId(1));

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("restriction resolves");

        assert!(matches!(
            &state.restrictions[0],
            GameRestriction::ProhibitActivity {
                source: ObjectId(7),
                affected_players: RestrictionPlayerScope::SpecificPlayer(PlayerId(1)),
                expiry: RestrictionExpiry::UntilPlayerNextTurn {
                    player: PlayerId(0)
                },
                activity: ProhibitedActivity::Attack {
                    defended: Some(AttackTargetFilter::PlayerOrPlaneswalker),
                    protected_player: Some(PlayerId(0)),
                    protected_scope: None,
                },
            }
        ));
    }

    /// CR 608.2c + CR 500.7: Kang's "that turn" prohibition installs only from a
    /// SINGULAR grant made by the same resolution. No grant (no recipient, count
    /// zero) and two grants leave no antecedent; exactly one binds that turn's
    /// minted id.
    #[test]
    fn granted_turn_prohibition_binds_only_a_singular_grant() {
        use crate::types::identifiers::ExtraTurnId;

        let prohibition = || {
            ResolvedAbility::new(
                Effect::AddRestriction {
                    restriction: GameRestriction::ProhibitActivity {
                        source: ObjectId(0),
                        affected_players: RestrictionPlayerScope::AllPlayers,
                        expiry: RestrictionExpiry::EndOfTurn,
                        activity: ProhibitedActivity::ActivateAbilities {
                            exemption: crate::types::statics::ActivationExemption::None,
                            only_tag: Some(crate::types::ability::AbilityTag::PowerUp),
                        },
                    },
                },
                vec![],
                ObjectId(7),
                PlayerId(0),
            )
            .duration(Duration::UntilEndOfGrantedTurn { turn: None })
        };

        // No grant: no antecedent, so nothing is installed.
        let mut state = GameState::new_two_player(42);
        let mut events = Vec::new();
        resolve(&mut state, &prohibition(), &mut events)
            .expect("the unbound restriction resolves as a no-op");
        assert!(state.restrictions.is_empty(), "no grant installs nothing");

        // Two grants: the anaphor is singular, so this is not a reading either.
        let mut state = GameState::new_two_player(42);
        state.last_granted_extra_turn_ids = vec![ExtraTurnId(1), ExtraTurnId(2)];
        let mut events = Vec::new();
        resolve(&mut state, &prohibition(), &mut events)
            .expect("the ambiguous restriction resolves as a no-op");
        assert!(
            state.restrictions.is_empty(),
            "two grants install nothing (the anaphor is singular)"
        );

        // Positive control: a singular grant binds exactly that turn's identity.
        let mut state = GameState::new_two_player(42);
        state.last_granted_extra_turn_ids = vec![ExtraTurnId(7)];
        let mut events = Vec::new();
        resolve(&mut state, &prohibition(), &mut events).expect("the bound restriction resolves");
        assert_eq!(
            state.restrictions.len(),
            1,
            "a singular grant installs exactly one restriction"
        );
        assert!(matches!(
            &state.restrictions[0],
            GameRestriction::ProhibitActivity {
                expiry: RestrictionExpiry::UntilEndOfGrantedTurn {
                    turn: ExtraTurnId(7)
                },
                ..
            }
        ));
    }
}
