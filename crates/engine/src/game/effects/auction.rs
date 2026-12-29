use super::{
    apply_parent_chain_context, player_scope_members, EffectStep, ResolutionProgress, TailOwnership,
};
use crate::game::players::{self, is_alive, SubstituteChooserPreference};
use crate::types::ability::{
    BidOpening, ChosenAttribute, ControllerRef, Effect, EffectError, EffectKind, FreeEntry,
    PlayerFilter, ResolvedAbility, TargetFilter,
};
use crate::types::events::GameEvent;
use crate::types::game_state::{
    AuctionRound, GameState, HighBid, PendingContinuation, WaitingFor, ZoneOpponentChooserPurpose,
};
use crate::types::player::PlayerId;

// CR 608.2c + CR 608.2h: take one snapshot, starting with the controller,
// including the current controller of any targeted spell.
pub(crate) fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    bidders: &PlayerFilter,
    opening: BidOpening,
    events: &mut Vec<GameEvent>,
) -> Result<EffectStep, EffectError> {
    let controller = ability.controller;
    let order = players::apnap_order_from(state, Some(ControllerRef::You.into()), controller);
    let bidders = player_scope_members(state, bidders, ability, order);
    let mut tail = ability.sub_ability.clone().ok_or_else(missing_payoff)?;
    if super::should_propagate_parent_targets(ability, &tail) {
        tail.mirror_targets_from(ability);
    }
    apply_parent_chain_context(&mut tail, ability, None, state);
    state.park_ability_continuation(PendingContinuation::new(tail, state));
    let mut round = AuctionRound {
        player: controller,
        high: None,
        outstanding: Vec::new(),
        bidders,
        controller,
        source_id: ability.source_id,
    };
    if let BidOpening::Fixed(amount) = opening {
        round.raise(controller, amount);
    }
    Ok(EffectStep {
        progress: reconcile_auction(state, round, events)?,
        tail: TailOwnership::Transferred,
        result: None,
        private_look: None,
        battlefield_arrivals: None,
        parked_zone_group: None,
    })
}

impl AuctionRound {
    pub(crate) fn from_prompt(wait: &WaitingFor) -> Option<Self> {
        match wait {
            WaitingFor::AuctionBid {
                player,
                high,
                outstanding,
                bidders,
                controller,
                source_id,
                ..
            } => Some(Self {
                player: *player,
                high: *high,
                outstanding: outstanding.clone(),
                bidders: bidders.clone(),
                controller: *controller,
                source_id: *source_id,
            }),
            WaitingFor::ChooseFromZoneOpponentChooser {
                suspended_auction: Some(round),
                ..
            } => Some((**round).clone()),
            _ => None,
        }
    }

    // CR 107.1c + CR 119.3: the bid is life loss, never a payment.
    fn domain(&self) -> Option<FreeEntry> {
        let min = match self.high {
            None => 0,
            Some(high) => high.amount.checked_add(1)?,
        };
        Some(FreeEntry::Number { min, max: u32::MAX })
    }

    // CR 608.2c: only declines since the last raise count. The opener
    // can have left before a substitute supplies the required amount.
    fn raise(&mut self, bidder: PlayerId, amount: u32) {
        self.high = Some(HighBid { bidder, amount });
        if let Some(pos) = self.bidders.iter().position(|&p| p == bidder) {
            self.bidders.rotate_left(pos + 1);
        }
        self.outstanding = self
            .bidders
            .iter()
            .copied()
            .filter(|&p| p != bidder)
            .collect();
    }

    pub(crate) fn submit(&mut self, amount: Option<u32>) -> Result<(), EffectError> {
        match (amount, self.domain()) {
            (Some(amount), Some(FreeEntry::Number { min, max }))
                if (min..=max).contains(&amount) =>
            {
                let bidder = if self.high.is_none() {
                    self.controller
                } else {
                    self.player
                };
                self.raise(bidder, amount);
            }
            (None, _) if self.high.is_some() => self.outstanding.retain(|&p| p != self.player),
            (None, _) => {
                return Err(EffectError::InvalidParam(
                    "the opening bid is mandatory".into(),
                ))
            }
            (Some(_), _) => {
                return Err(EffectError::InvalidParam(
                    "the bid must exceed the standing bid".into(),
                ))
            }
        }
        Ok(())
    }
}

// CR 800.4i: a departed player's bid stands. Only the list of players
// who can still answer changes on departure.
pub(crate) fn reconcile_auction(
    state: &mut GameState,
    mut round: AuctionRound,
    events: &mut Vec<GameEvent>,
) -> Result<ResolutionProgress, EffectError> {
    round.bidders.retain(|&p| is_alive(state, p));
    round.outstanding.retain(|&p| is_alive(state, p));
    if let Some(high) = round.high {
        let Some(&next) = round.outstanding.first() else {
            settle_auction(state, high)?;
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::BidLife,
                source_id: round.source_id,
                subject: None,
            });
            return Ok(ResolutionProgress::Queued);
        };
        round.player = next;
    } else if !is_alive(state, round.player) {
        // CR 800.4g + CR 800.4h: substitute only the decision maker.
        let election = players::substitute_chooser_election_for_controller(
            state,
            round.controller,
            SubstituteChooserPreference::Unrestricted,
            is_alive,
        );
        if election.candidates.len() > 1 {
            let ability = state
                .active_ability_continuation()
                .ok_or_else(missing_payoff)?
                .chain
                .clone();
            state.set_waiting_for(WaitingFor::ChooseFromZoneOpponentChooser {
                player: election.elector,
                candidates: election.candidates,
                ability,
                prior_choices: Default::default(),
                purpose: ZoneOpponentChooserPurpose::SubstituteChooser,
                outside_game_subset: None,
                suspended_vote: None,
                suspended_auction: Some(Box::new(round)),
            });
            return Ok(ResolutionProgress::Waiting);
        }
        round.player = election.elector;
    }
    state.set_waiting_for(WaitingFor::AuctionBid {
        player: round.player,
        high: round.high,
        raise: round.domain(),
        outstanding: round.outstanding,
        bidders: round.bidders,
        controller: round.controller,
        source_id: round.source_id,
    });
    Ok(ResolutionProgress::Waiting)
}

fn missing_payoff() -> EffectError {
    EffectError::MissingParam("auction payoff".into())
}

// CR 608.2c + CR 119.3: bind the result before the ordinary continuation
// runs, so even a replacement that suspends the payoff sees the same winner.
fn settle_auction(state: &mut GameState, high: HighBid) -> Result<(), EffectError> {
    let alive = is_alive(state, high.bidder);
    if alive {
        let player = state
            .players
            .iter_mut()
            .find(|p| p.id == high.bidder)
            .ok_or(EffectError::PlayerNotFound)?;
        player.replace_chosen_number(high.amount, ChosenAttribute::RevealedNumber);
    }
    let tail = &mut state
        .active_ability_continuation_frame_mut()
        .ok_or_else(missing_payoff)?
        .pending
        .chain;
    tail.set_scoped_player_recursive(high.bidder);
    // CR 800.4b + CR 608.2m + CR 609.3: skip impossible instructions
    // before replacement processing, retaining independent riders.
    if !alive {
        let mut next = Some(tail.as_mut());
        while let Some(node) = next {
            if matches!(
                node.effect,
                Effect::LoseLife {
                    target: Some(TargetFilter::ScopedPlayer),
                    ..
                } | Effect::Draw {
                    target: TargetFilter::ScopedPlayer,
                    ..
                } | Effect::GiveControl {
                    recipient: TargetFilter::ScopedPlayer,
                    ..
                }
            ) {
                node.effect = Effect::NoOp;
            }
            next = node.sub_ability.as_deref_mut();
        }
    }
    Ok(())
}
