//! Emperor (CR 809) — two teams of three players, each centered on an emperor.
//!
//! Seat layout (CR 809.2):
//! - Team 0: `PlayerId(0)` (general), `PlayerId(1)` (emperor), `PlayerId(2)` (general)
//! - Team 1: `PlayerId(3)` (general), `PlayerId(4)` (emperor), `PlayerId(5)` (general)
//!
//! Default options (CR 809.3):
//! - CR 809.3a: Limited range of influence — 1 for generals, 2 for emperors
//!   (`FormatConfig::emperor()` seeds `default_range: 1` with `player_overrides`
//!   for seats 1 and 4).
//! - CR 809.3c: Players may attack only an opponent seated immediately next to
//!   them, a planeswalker controlled by such an opponent, or a battle protected
//!   by such an opponent.
//! - CR 809.4: Starting emperor is chosen randomly; turn order proceeds left.
//! - CR 809.5a–c: A team wins if its emperor wins, loses if its emperor loses,
//!   and draws if its emperor draws.
//! - CR 809.7: Team resources (life, poison, hands, mana) are NOT shared.
//!
//! - CR 809.3b / CR 804.2: Deploy Creatures — every creature may activate
//!   `{T}: Target teammate gains control of this creature. Activate only as a
//!   sorcery.` via `GameAction::DeployCreature { creature, recipient }`.

use rand::Rng;

use crate::game::casting;
use crate::game::casting_targets;
use crate::game::combat;
use crate::game::engine::{EngineError, PriorityAnnouncementFacadeAccess, PriorityPrincipal};
use crate::game::keywords::ProtectionSourceRef;
use crate::game::mana_payment;
use crate::game::players;
use crate::game::priority;
use crate::game::range::{self, distance_in_seats};
use crate::game::restrictions;
use crate::game::stack;
use crate::game::static_abilities;
use crate::game::topology;
use crate::types::ability::{
    AbilityCost, AbilityDefinition, AbilityKind, Effect, ResolvedAbility, StackAbilityKind,
    TargetFilter, TargetRef,
};
use crate::types::card_type::CoreType;
use crate::types::events::{
    AbilityTargeter, ActivatedAbilityKind, BoundActivationCost, GameEvent, Targeter,
};
use crate::types::format::{FormatTopology, WinRule};
use crate::types::game_state::{
    CastPaymentMode, GameState, RandomDraw, StackEntry, StackEntryKind, WaitingFor,
};
use crate::types::identifiers::ObjectId;
use crate::types::mana::{LifePaymentColors, ManaCost};
use crate::types::phase::Phase;
use crate::types::player::PlayerId;
use crate::types::zones::Zone;

/// Whether the game uses Emperor rules (`WinRule::Emperor`).
pub(crate) fn is_emperor_format(state: &GameState) -> bool {
    state.format_config.format.win_rule() == WinRule::Emperor
}

/// CR 809.2: whether `player` sits in their team's emperor (middle) seat.
///
/// For `FixedTeams { team_size: 3, .. }`, each team's seats are contiguous
/// triples `[3k, 3k+1, 3k+2]`, and seat `3k+1` is that team's emperor.
pub(crate) fn is_emperor(state: &GameState, player: PlayerId) -> bool {
    if !is_emperor_format(state) {
        return false;
    }
    matches!(
        state.format_config.topology(),
        FormatTopology::FixedTeams { team_size: 3, .. }
    ) && player.0 % 3 == 1
}

/// All emperor seats in `seat_order`, optionally restricted to living seats.
pub(crate) fn living_emperors(state: &GameState) -> Vec<PlayerId> {
    state
        .seat_order
        .iter()
        .copied()
        .filter(|&pid| is_emperor(state, pid) && players::is_alive(state, pid))
        .collect()
}

/// CR 809.3c: whether `defender` is an opponent seated immediately next to
/// `attacker` along the ring of living players (eliminated players are skipped
/// so the ring closes).
pub(crate) fn is_adjacent_opponent(
    state: &GameState,
    attacker: PlayerId,
    defender: PlayerId,
) -> bool {
    if !is_emperor_format(state) || attacker == defender {
        return false;
    }
    !topology::teammates(state, attacker).contains(&defender)
        && distance_in_seats(state, attacker, defender) == Some(1)
}

/// CR 809.4: randomly select which living emperor takes the first turn.
pub(crate) fn pick_starting_emperor(state: &mut GameState) -> PlayerId {
    let candidates = living_emperors(state);
    if candidates.is_empty() {
        return state.seat_order.first().copied().unwrap_or(PlayerId(0));
    }
    let idx = state
        .rng
        .draw(RandomDraw::Outcome)
        .random_range(0..candidates.len());
    candidates[idx]
}

/// CR 809.5a: all members of the winning emperor's team (including any general
/// who lost earlier per CR 104.2c) once at most one living emperor remains.
/// Returns empty while two or more emperors are still in the game or on a draw.
pub(crate) fn emperor_winners_from_living(state: &GameState) -> Vec<PlayerId> {
    let alive = living_emperors(state);
    if alive.len() != 1 {
        return Vec::new();
    }
    topology::winning_side(state, alive[0])
}

/// Synthetic `AbilityDefinition` representing CR 804.2 Deploy Creatures:
/// `{T}: Target teammate gains control of this creature. Activate only as a sorcery.`
fn deploy_ability_def() -> AbilityDefinition {
    AbilityDefinition::new(
        AbilityKind::Activated,
        Effect::GiveControl {
            target: TargetFilter::SelfRef,
            recipient: TargetFilter::Any,
        },
    )
    .cost(AbilityCost::Tap)
}

/// CR 602.2b + CR 601.2f: price the granted Deploy ability through the
/// activation-cost authority — the printed `{T}` plus every static raise or
/// reduction that touches it (Suppression Field's `{2}`). `recipient` feeds
/// target-gated modifiers, so the price matches the committed assignment.
fn deploy_total_cost(
    state: &GameState,
    player: PlayerId,
    creature: ObjectId,
    recipient: PlayerId,
) -> AbilityCost {
    let def = deploy_ability_def();
    let candidate = ResolvedAbility::new(
        Effect::GiveControl {
            target: TargetFilter::SelfRef,
            recipient: TargetFilter::Any,
        },
        vec![TargetRef::Player(recipient)],
        creature,
        player,
    );
    let independent = casting::collect_activation_cost_modifiers(
        state,
        &def,
        player,
        creature,
        casting::TargetGating::Independent,
    );
    let committed = casting::collect_activation_cost_modifiers(
        state,
        &def,
        player,
        creature,
        casting::TargetGating::Committed(&candidate),
    );
    let mut reductions = independent.reductions;
    reductions.extend(committed.reductions);
    casting::fold_activation_cost(
        &AbilityCost::Tap,
        independent.raise_total + committed.raise_total,
        &reductions,
        None,
        None,
    )
}

/// CR 602.2b: whether `player` can pay Deploy's priced total right now.
/// Drives both the offer gate and the action's refusal, so an unpaid
/// increase never reaches the stack.
fn deploy_cost_is_payable(
    state: &GameState,
    player: PlayerId,
    creature: ObjectId,
    recipient: PlayerId,
) -> bool {
    let total = deploy_total_cost(state, player, creature, recipient);
    casting::can_pay_ability_cost_now(
        state,
        player,
        creature,
        &total,
        None,
        &casting::ActivationLifeWindow::for_payment_mode(player, creature, CastPaymentMode::Auto),
    )
}

/// The mana Deploy's priced total demands: the sum of its mana legs. The
/// printed ability has none; raises add generic (Suppression Field's `{2}`).
/// Mirrors the prompt path's engine-authored locked totals.
fn deploy_mana_component(total: &AbilityCost) -> ManaCost {
    match total {
        AbilityCost::Mana { cost } => cost.clone(),
        AbilityCost::Composite { costs } => costs
            .iter()
            .map(deploy_mana_component)
            .fold(ManaCost::zero(), |sum, leg| {
                restrictions::add_mana_cost(&sum, &leg)
            }),
        _ => ManaCost::zero(),
    }
}

/// CR 601.2h + CR 602.2b: collect Deploy's priced mana increase from
/// `player`'s pool BEFORE tapping — no partial payments, so a failed
/// collection leaves the creature untapped. Auto-selects from the pool like
/// an Auto payment (Deploy has no payment UI) and refuses life payments it
/// cannot prompt for.
fn pay_deploy_mana_increase(
    state: &mut GameState,
    player: PlayerId,
    creature: ObjectId,
    total: &AbilityCost,
) -> Result<(), EngineError> {
    let mana = deploy_mana_component(total);
    if mana.is_without_paying_mana() {
        return Ok(());
    }
    state.restamp_pool_pip_ids(player);
    let pool = &state
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("player exists")
        .mana_pool;
    let activation_context = casting::activation_payment_context(state, creature, None);
    let activation_ctx = activation_context.as_payment_context();
    let (spent_units, _) = mana_payment::select_mana_payment_with_life_budget(
        pool,
        &mana,
        None,
        Some(&activation_ctx),
        None,
        None,
        LifePaymentColors::EMPTY,
        &[],
        Some(0),
    )
    .map_err(|_| {
        EngineError::ActionNotAllowed(
            "Cannot pay Deploy Creatures' additional mana cost".to_string(),
        )
    })?;
    let recipient = state.mana_payment_recipient(creature, player);
    state
        .resolve_and_apply_mana_spend(player, recipient, &spent_units)
        .map_err(|_| {
            EngineError::ActionNotAllowed(
                "Mana pool changed before Deploy payment applied".to_string(),
            )
        })
}

/// CR 804.2 + CR 809.3b: validate Deploy Creatures —
/// `{T}: Target teammate gains control of this creature. Activate only as a sorcery.`
/// Also enforces CR 801.4/801.2 range of influence on `recipient` (so in 6p
/// Emperor a general with range 1 deploys to their emperor, not directly to
/// the other general 2 seats away).
pub(crate) fn validate_deploy_creature(
    state: &GameState,
    player: PlayerId,
    creature: ObjectId,
    recipient: PlayerId,
) -> Result<(), EngineError> {
    if !is_emperor_format(state) {
        return Err(EngineError::InvalidAction(
            "Deploy Creatures is only available in Emperor games (CR 809.3b)".to_string(),
        ));
    }
    // CR 307.5: Activate only as a sorcery (active player's main phase, empty stack).
    if state.active_player != player
        || !matches!(state.phase, Phase::PreCombatMain | Phase::PostCombatMain)
        || !state.stack.is_empty()
    {
        return Err(EngineError::InvalidAction(
            "Deploy Creatures can only be activated as a sorcery (CR 804.2)".to_string(),
        ));
    }
    let Some(obj) = state.objects.get(&creature) else {
        return Err(EngineError::InvalidAction(
            "Deployed creature does not exist".to_string(),
        ));
    };
    if obj.zone != Zone::Battlefield || !obj.is_phased_in() {
        return Err(EngineError::InvalidAction(
            "Deployed creature must be phased in on the battlefield".to_string(),
        ));
    }
    if !obj.card_types.core_types.contains(&CoreType::Creature) {
        return Err(EngineError::InvalidAction(
            "Only creatures can be deployed (CR 804.2)".to_string(),
        ));
    }
    if obj.controller != player {
        return Err(EngineError::InvalidAction(
            "You can only deploy a creature you control".to_string(),
        ));
    }
    if obj.tapped {
        return Err(EngineError::InvalidAction(
            "Deployed creature is already tapped".to_string(),
        ));
    }
    // CR 302.6: {T} cost requires freedom from summoning sickness (or haste).
    if combat::has_summoning_sickness(obj) {
        return Err(EngineError::InvalidAction(
            "Creature has summoning sickness and cannot tap to deploy (CR 302.6)".to_string(),
        ));
    }
    if recipient == player || !topology::teammates(state, player).contains(&recipient) {
        return Err(EngineError::InvalidAction(
            "Deploy Creatures must target a teammate (CR 804.2)".to_string(),
        ));
    }
    if !players::is_alive(state, recipient) {
        return Err(EngineError::InvalidAction(
            "Target teammate is no longer in the game".to_string(),
        ));
    }
    // CR 602.5: respect activated-ability prohibitions (Pithing Needle, Linvala,
    // Cursed Totem, City of Solitude, temporary ActivateAbilities bans).
    if casting::is_activated_ability_prohibited(state, player, creature, &deploy_ability_def()) {
        return Err(EngineError::InvalidAction(
            "Activated abilities of this creature cannot be activated right now (CR 602.5)"
                .to_string(),
        ));
    }
    // CR 801.4: target player must be within the activator's range of influence.
    if !range::player_in_range_opt(state.range_snapshot.as_ref(), player, recipient) {
        return Err(EngineError::InvalidAction(
            "Target teammate is outside your range of influence (CR 801.4)".to_string(),
        ));
    }
    // CR 702.18a / CR 702.11c / CR 702.16b: target teammate must be legally
    // targetable (e.g. not shrouded or protected from the creature).
    if static_abilities::player_cannot_be_targeted_from(
        state,
        recipient,
        player,
        ProtectionSourceRef::Live(obj),
        Some(obj.name.as_str()),
        Some(player),
    ) {
        return Err(EngineError::InvalidAction(
            "Target teammate cannot be targeted by Deploy Creatures".to_string(),
        ));
    }
    // CR 602.2b: the priced increase must be payable now — a general with no
    // mana cannot deploy under Suppression Field.
    if !deploy_cost_is_payable(state, player, creature, recipient) {
        return Err(EngineError::ActionNotAllowed(
            "Cannot pay Deploy Creatures' additional mana cost".to_string(),
        ));
    }
    Ok(())
}

/// CR 804.2 + CR 809.3b: pay `{T}` and push the Deploy Creatures activated
/// ability onto the stack. Resolution runs through `gain_control::resolve_give`
/// (Layer 2 `Duration::Permanent` control change).
pub(crate) fn handle_deploy_creature(
    state: &mut GameState,
    player: PlayerId,
    creature: ObjectId,
    recipient: PlayerId,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    validate_deploy_creature(state, player, creature, recipient)?;
    // CR 601.2h + CR 602.2b: collect the priced mana increase BEFORE tapping —
    // a failed collection leaves the creature untapped (validate already
    // proved the total payable, so this only re-prices the same total).
    let total = deploy_total_cost(state, player, creature, recipient);
    pay_deploy_mana_increase(state, player, creature, &total)?;
    let incarnation = {
        let obj = state
            .objects
            .get_mut(&creature)
            .expect("validated battlefield creature");
        obj.tapped = true;
        obj.incarnation
    };
    events.push(GameEvent::PermanentTapped {
        object_id: creature,
        player: Some(player),
        caused_by: None,
        incarnation: Some(incarnation),
        origin: Some(crate::types::events::TapOrigin::CostOrEffect),
    });

    let ability = ResolvedAbility::new(
        Effect::GiveControl {
            target: TargetFilter::SelfRef,
            recipient: TargetFilter::Any,
        },
        vec![TargetRef::Player(recipient)],
        creature,
        player,
    );
    let entry_id = ObjectId(state.next_object_id);
    state.next_object_id += 1;
    stack::push_to_stack(
        state,
        StackEntry {
            id: entry_id,
            source_id: creature,
            controller: player,
            kind: StackEntryKind::ActivatedAbility {
                source_id: creature,
                ability: Box::new(ability),
            },
        },
        events,
    );
    // CR 602.2b + CR 601.2c: publish AbilityActivated and BecomesTarget so
    // triggers watching activated abilities or targeting a player fire.
    casting_targets::emit_ability_activated(
        state,
        player,
        creature,
        ActivatedAbilityKind::Normal,
        BoundActivationCost::Cost(Box::new(AbilityCost::Tap)),
        Some(entry_id),
        Zone::Battlefield,
        events,
    );
    casting::emit_targeting_events(
        state,
        &[TargetRef::Player(recipient)],
        creature,
        player,
        Some(Targeter::Ability(AbilityTargeter {
            kind: StackAbilityKind::Activated,
            stack_entry: Some(entry_id),
        })),
        events,
    );
    priority::clear_priority_passes(state);
    Ok(WaitingFor::Priority { player })
}

/// Enumerate every legal `(creature, recipient)` Deploy Creatures pair for
/// `player` (empty outside Emperor or outside sorcery timing).
pub(crate) fn legal_deploy_creatures(
    state: &GameState,
    player: PlayerId,
) -> Vec<(ObjectId, PlayerId)> {
    if !is_emperor_format(state)
        || state.active_player != player
        || !matches!(state.phase, Phase::PreCombatMain | Phase::PostCombatMain)
        || !state.stack.is_empty()
    {
        return Vec::new();
    }
    let recipients: Vec<PlayerId> = topology::teammates(state, player)
        .into_iter()
        .filter(|&mate| {
            players::is_alive(state, mate)
                && range::player_in_range_opt(state.range_snapshot.as_ref(), player, mate)
        })
        .collect();
    if recipients.is_empty() {
        return Vec::new();
    }
    let deploy_def = deploy_ability_def();
    let mut out = Vec::new();
    for &cid in &state.battlefield {
        let Some(obj) = state.objects.get(&cid) else {
            continue;
        };
        if obj.controller == player
            && obj.is_phased_in()
            && !obj.tapped
            && obj.card_types.core_types.contains(&CoreType::Creature)
            && !combat::has_summoning_sickness(obj)
            && !casting::is_activated_ability_prohibited(state, player, cid, &deploy_def)
        {
            for &recipient in &recipients {
                // CR 602.2b: only offer pairs whose priced total is payable
                // now — an unpaid increase never reaches the menu.
                if !static_abilities::player_cannot_be_targeted_from(
                    state,
                    recipient,
                    player,
                    ProtectionSourceRef::Live(obj),
                    Some(obj.name.as_str()),
                    Some(player),
                ) && deploy_cost_is_payable(state, player, cid, recipient)
                {
                    out.push((cid, recipient));
                }
            }
        }
    }
    out
}

/// An engine-authored Deploy Creatures announcement for the Priority
/// preflight. Carries the exact pair the ordinary reducer arm replays; the
/// reducer revalidates both seats when replaying on a clone.
pub(in crate::game) struct PriorityDeployCreatureAnnouncement {
    creature: ObjectId,
    recipient: PlayerId,
}

impl PriorityDeployCreatureAnnouncement {
    fn new(creature: ObjectId, recipient: PlayerId) -> Self {
        Self {
            creature,
            recipient,
        }
    }

    pub(in crate::game) fn creature(&self, _access: &PriorityAnnouncementFacadeAccess) -> ObjectId {
        self.creature
    }

    pub(in crate::game) fn recipient(
        &self,
        _access: &PriorityAnnouncementFacadeAccess,
    ) -> PlayerId {
        self.recipient
    }
}

/// CR 804.2 + CR 809.3b: every legal Deploy Creatures pair for the
/// preflight's semantic holder (empty outside Emperor games and outside
/// sorcery timing — the same gates as the ordinary reducer arm).
pub(in crate::game) fn priority_deploy_creature_announcements(
    state: &GameState,
    principal: &PriorityPrincipal,
) -> Vec<PriorityDeployCreatureAnnouncement> {
    legal_deploy_creatures(state, principal.semantic_holder())
        .into_iter()
        .map(|(creature, recipient)| PriorityDeployCreatureAnnouncement::new(creature, recipient))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::combat::{get_valid_attack_targets, AttackTarget};
    use crate::game::elimination;
    use crate::game::range;
    use crate::types::events::LossReason;
    use crate::types::format::{FormatConfig, GameFormat, TurnStructure};
    use crate::types::game_state::WaitingFor;
    use std::str::FromStr;

    fn fresh_emperor_state(seed: u64) -> GameState {
        let mut state = GameState::new(FormatConfig::emperor(), 6, seed);
        state.range_snapshot = range::snapshot(&state);
        state
    }

    #[test]
    fn emperor_config_and_unshared_resources_cr_809_1_2_7() {
        let cfg = FormatConfig::emperor();
        assert_eq!(cfg.format, GameFormat::Emperor);
        assert_eq!(cfg.starting_life, 20);
        assert_eq!(cfg.min_players, 6);
        assert_eq!(cfg.max_players, 6);
        assert!(!cfg.team_based);
        assert!(!cfg.format.is_two_headed_giant_family());
        assert_eq!(cfg.poison_counter_threshold, Some(10));
        assert_eq!(
            cfg.topology(),
            FormatTopology::FixedTeams {
                team_size: 3,
                team_count: 2,
                turn_structure: TurnStructure::IndividualTurns,
            }
        );
        assert_eq!(
            GameFormat::from_str("Emperor").unwrap(),
            GameFormat::Emperor
        );
        assert_eq!(GameFormat::Emperor.to_string(), "Emperor");
        assert!(cfg.validate_for_player_count(6).is_ok());
        assert!(cfg.validate_for_player_count(4).is_err());

        let state = fresh_emperor_state(7);
        assert_eq!(state.players.len(), 6);
        for p in &state.players {
            assert_eq!(p.life, 20, "CR 809.7: each player starts at full 20 life");
            assert!(!topology::has_shared_life(&state, p.id));
            assert!(!topology::has_shared_poison(&state, p.id));
        }
        assert_eq!(
            topology::team_id(&state, PlayerId(0)),
            topology::team_id(&state, PlayerId(2))
        );
        assert_ne!(
            topology::team_id(&state, PlayerId(2)),
            topology::team_id(&state, PlayerId(3))
        );
        assert!(is_emperor(&state, PlayerId(1)));
        assert!(is_emperor(&state, PlayerId(4)));
        assert!(!is_emperor(&state, PlayerId(0)));
        assert!(!is_emperor(&state, PlayerId(2)));
        assert!(!is_emperor(&state, PlayerId(3)));
        assert!(!is_emperor(&state, PlayerId(5)));
    }

    #[test]
    fn emperor_asymmetric_range_of_influence_cr_809_3a() {
        let state = fresh_emperor_state(11);
        let snap = state
            .range_snapshot
            .as_ref()
            .expect("Emperor enables CR 801 limited range of influence by default");

        // General 0 has range 1: reaches {0, 1, 5}, not 2, 3, or 4.
        let g0 = snap.0.get(&PlayerId(0)).unwrap();
        assert_eq!(
            g0.iter().copied().collect::<Vec<_>>(),
            vec![PlayerId(0), PlayerId(1), PlayerId(5)]
        );
        // Emperor 1 has range 2: reaches {0, 1, 2, 3, 5}, not opposing emperor 4.
        let e1 = snap.0.get(&PlayerId(1)).unwrap();
        assert_eq!(
            e1.iter().copied().collect::<Vec<_>>(),
            vec![
                PlayerId(0),
                PlayerId(1),
                PlayerId(2),
                PlayerId(3),
                PlayerId(5)
            ]
        );
    }

    #[test]
    fn emperor_attack_adjacent_only_and_ring_closes_cr_809_3c() {
        let mut state = fresh_emperor_state(13);

        // General 0 is adjacent to teammate 1 and opponent 5 -> can attack only 5.
        state.active_player = PlayerId(0);
        assert_eq!(
            get_valid_attack_targets(&state),
            vec![AttackTarget::Player(PlayerId(5))]
        );

        // Emperor 1 sits between teammates 0 and 2 -> cannot attack anyone initially.
        state.active_player = PlayerId(1);
        assert!(get_valid_attack_targets(&state).is_empty());

        // Eliminate general 2 -> emperor 1 is now adjacent to opposing general 3.
        let mut events = Vec::new();
        elimination::eliminate_player(&mut state, PlayerId(2), LossReason::LifeTotal, &mut events);
        state.range_snapshot = range::snapshot(&state);
        assert_eq!(
            get_valid_attack_targets(&state),
            vec![AttackTarget::Player(PlayerId(3))]
        );
    }

    #[test]
    fn emperor_starting_player_is_an_emperor_cr_809_4() {
        let mut saw_1 = false;
        let mut saw_4 = false;
        for seed in 0..40u64 {
            let mut state = fresh_emperor_state(seed);
            let _ = crate::game::engine::start_game(&mut state);
            assert!(
                is_emperor(&state, state.active_player),
                "CR 809.4: starting player must be an emperor, got {:?}",
                state.active_player
            );
            saw_1 |= state.active_player == PlayerId(1);
            saw_4 |= state.active_player == PlayerId(4);
        }
        assert!(saw_1 && saw_4, "CR 809.4: both emperors must be selectable");
    }

    #[test]
    fn emperor_win_and_loss_follow_emperor_cr_809_5() {
        let mut state = fresh_emperor_state(17);
        let mut events = Vec::new();

        // Losing a general does NOT end the game or eliminate teammates.
        elimination::eliminate_player(&mut state, PlayerId(0), LossReason::LifeTotal, &mut events);
        assert!(players::is_alive(&state, PlayerId(1)));
        assert!(players::is_alive(&state, PlayerId(2)));
        assert!(!matches!(state.waiting_for, WaitingFor::GameOver { .. }));

        // Losing emperor 4 eliminates all of team 1 immediately and team 0
        // (including previously-eliminated general 0 per CR 104.2c) wins!
        elimination::eliminate_player(&mut state, PlayerId(4), LossReason::LifeTotal, &mut events);
        assert!(!players::is_alive(&state, PlayerId(3)));
        assert!(!players::is_alive(&state, PlayerId(4)));
        assert!(!players::is_alive(&state, PlayerId(5)));
        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(1))
            }
        ));
        assert_eq!(
            elimination::game_winners(&state),
            vec![PlayerId(0), PlayerId(1), PlayerId(2)]
        );
    }

    #[test]
    fn emperor_deploy_creatures_cr_804_2_and_roi() {
        use crate::game::stack;
        use crate::game::zones::create_object;
        use crate::types::CardId;

        let mut state = fresh_emperor_state(19);
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.phase = Phase::PreCombatMain;
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let creature = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&creature).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.summoning_sick = false;
        }

        // Legal deploy pairs for general 0 (range 1): emperor 1 ONLY (not general 2!).
        assert_eq!(
            legal_deploy_creatures(&state, PlayerId(0)),
            vec![(creature, PlayerId(1))]
        );
        assert!(validate_deploy_creature(&state, PlayerId(0), creature, PlayerId(2)).is_err());
        assert!(validate_deploy_creature(&state, PlayerId(0), creature, PlayerId(5)).is_err());

        // Summoning sickness blocks {T} cost (CR 302.6).
        state.objects.get_mut(&creature).unwrap().summoning_sick = true;
        assert!(validate_deploy_creature(&state, PlayerId(0), creature, PlayerId(1)).is_err());
        state.objects.get_mut(&creature).unwrap().summoning_sick = false;

        // Deploy taps creature and puts ActivatedAbility on stack (CR 804.2).
        let mut events = Vec::new();
        let wf =
            handle_deploy_creature(&mut state, PlayerId(0), creature, PlayerId(1), &mut events)
                .expect("deploy to emperor should succeed");
        assert!(matches!(
            wf,
            WaitingFor::Priority {
                player: PlayerId(0)
            }
        ));
        assert!(state.objects[&creature].tapped);
        assert_eq!(state.stack.len(), 1);
        assert!(events.iter().any(
            |e| matches!(e, GameEvent::PermanentTapped { object_id, .. } if *object_id == creature)
        ));
        assert!(events.iter().any(
            |e| matches!(e, GameEvent::AbilityActivated { source_id, .. } if *source_id == creature)
        ));
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::BecomesTarget { target: TargetRef::Player(PlayerId(1)), source_id, .. }
                if *source_id == creature
        )));

        // Non-empty stack rejects sorcery-speed deploy (CR 307.5).
        assert!(validate_deploy_creature(&state, PlayerId(0), creature, PlayerId(1)).is_err());

        // Resolve stack -> emperor 1 gains permanent control!
        let _ = stack::resolve_top(&mut state, &mut events);
        crate::game::layers::flush_layers(&mut state);
        assert_eq!(state.objects[&creature].controller, PlayerId(1));
    }

    #[test]
    fn emperor_commander_starts_at_40_unshared_with_emperor_rules() {
        let mut state = GameState::new(FormatConfig::emperor_commander(), 6, 23);
        state.range_snapshot = range::snapshot(&state);
        assert_eq!(state.players.len(), 6);
        for p in &state.players {
            assert_eq!(
                p.life, 40,
                "CR 809.7 + CR 903.7: each Emperor Commander seat starts at full 40 life"
            );
            assert!(!topology::has_shared_life(&state, p.id));
            assert!(!topology::has_shared_poison(&state, p.id));
        }
        assert!(is_emperor(&state, PlayerId(1)));
        assert!(is_emperor(&state, PlayerId(4)));

        // Asymmetric ROI carries through: general 0 has range 1, emperor 1 has range 2.
        let snap = state
            .range_snapshot
            .as_ref()
            .expect("Emperor Commander enables CR 801 limited ROI");
        assert_eq!(snap.0.get(&PlayerId(0)).unwrap().len(), 3);
        assert_eq!(snap.0.get(&PlayerId(1)).unwrap().len(), 5);

        // CR 809.3c: general 0 may attack only adjacent opponent 5.
        state.active_player = PlayerId(0);
        assert_eq!(
            get_valid_attack_targets(&state),
            vec![AttackTarget::Player(PlayerId(5))]
        );

        // CR 809.5: eliminating emperor 4 wins the game for team 0.
        let mut events = Vec::new();
        elimination::eliminate_player(&mut state, PlayerId(4), LossReason::LifeTotal, &mut events);
        assert_eq!(
            elimination::game_winners(&state),
            vec![PlayerId(0), PlayerId(1), PlayerId(2)]
        );
    }

    #[test]
    fn emperor_deploy_respects_shroud_and_activation_bans() {
        use crate::game::zones::create_object;
        use crate::types::ability::{
            ControllerRef, GameRestriction, ProhibitedActivity, RestrictionExpiry,
            RestrictionPlayerScope, StaticDefinition, TypedFilter,
        };
        use crate::types::statics::{ActivationExemption, StaticMode};
        use crate::types::CardId;

        let mut state = fresh_emperor_state(31);
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.phase = Phase::PreCombatMain;
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let creature = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&creature).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.summoning_sick = false;
        }
        assert_eq!(
            legal_deploy_creatures(&state, PlayerId(0)),
            vec![(creature, PlayerId(1))]
        );

        // CR 702.18a: Shroud on emperor 1 blocks Deploy Creatures targeting them.
        let shroud_src = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Ivory Mask".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&shroud_src)
            .unwrap()
            .static_definitions =
            vec![
                StaticDefinition::new(StaticMode::Shroud).affected(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::You),
                )),
            ]
            .into();
        crate::game::layers::flush_layers(&mut state);
        assert!(validate_deploy_creature(&state, PlayerId(0), creature, PlayerId(1)).is_err());
        assert!(legal_deploy_creatures(&state, PlayerId(0)).is_empty());

        // Remove shroud, then apply ProhibitActivity::ActivateAbilities (CR 602.5).
        state
            .objects
            .get_mut(&shroud_src)
            .unwrap()
            .static_definitions = Default::default();
        crate::game::layers::flush_layers(&mut state);
        assert!(validate_deploy_creature(&state, PlayerId(0), creature, PlayerId(1)).is_ok());

        state.restrictions.push(GameRestriction::ProhibitActivity {
            source: shroud_src,
            affected_players: RestrictionPlayerScope::SpecificPlayer(PlayerId(0)),
            expiry: RestrictionExpiry::EndOfTurn,
            activity: ProhibitedActivity::ActivateAbilities {
                exemption: ActivationExemption::ManaAbilities,
                only_tag: None,
            },
        });
        assert!(validate_deploy_creature(&state, PlayerId(0), creature, PlayerId(1)).is_err());
        assert!(legal_deploy_creatures(&state, PlayerId(0)).is_empty());
    }
}
