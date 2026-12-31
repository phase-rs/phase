//! CR 601.2b + CR 601.2g-h + CR 119.4: the life and mana a player can have once they have
//! used their mana sources, for the highest {X} they can announce.
//!
//! Life pays mana symbols (Phyrexian mana, K'rrik, Son of Yawgmoth) and other parts of a
//! cost, and using a source for mana can cost life (Mana Confluence), gain it (Pristine
//! Talisman) or lose what it would gain (Pristine Talisman under Tainted Remedy). A total of
//! mana from one set of sources and a total of life from another can promise an X that no
//! single payment reaches, so [`XFunding`] keeps the two together: each of its [`Funds`] is
//! what one choice of sources leaves.

use std::borrow::Cow;

use crate::types::ability::{AbilityCost, AbilityDefinition, Effect};
use crate::types::game_state::{
    GameState, ManaAbilityResume, ManaChoice, ManaChoiceContext, ManaChoicePrompt, WaitingFor,
};
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;

/// What one permanent, or one card in hand, is good for toward a payment.
pub(super) struct ManaSourceYield {
    pub(super) id: ObjectId,
    /// Each mana ability the player can activate now, by index, with the mana it nets.
    pub(super) abilities: Vec<(usize, u32)>,
    /// CR 702.51a: the mana that tapping it for convoke and the like pays instead.
    pub(super) tap_payment: u32,
}

impl ManaSourceYield {
    /// This estimate counts at most one use per source: the larger of one mana
    /// activation's yield and the tap payment.
    fn most_mana(&self) -> u32 {
        self.abilities
            .iter()
            .fold(self.tap_payment, |most, &(_, mana)| most.max(mana))
    }
}

/// CR 601.2g: whether life that a mana ability gains comes in time to pay the cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GainedLife {
    /// A manual payment: the player taps for mana first and pays life after.
    Spendable,
    /// An automatic payment settles its life on the total the player has before it taps.
    TooLate,
}

/// CR 119.4: whether anything but a mana ability's own cost pays life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LifeUse {
    /// The cost pays life, or has a symbol the player may pay with life.
    PaysCost,
    /// Only mana abilities pay life.
    OnlyManaAbilities,
}

/// The life and mana that one choice of sources leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Funds {
    life: i64,
    mana: u32,
    /// Life that may be spent on mana symbols. For an automatic payment this is
    /// capped at the life the player had before tapping: a life gained by a tapped
    /// mana ability pays the rest of the cost but not a symbol, so the gain can't
    /// fund both a symbol and itself.
    life_for_symbols: i64,
}

/// One way to use a source.
struct SourceUse {
    mana: u32,
    /// CR 119.4: the life its cost pays, which the player must have.
    life_paid: i64,
    /// What it does to the player's life total, its cost included.
    life_change: i64,
}

/// Every combination of life and mana the player can reach that no other one beats.
pub(super) struct XFunding {
    funds: Vec<Funds>,
}

impl XFunding {
    /// CR 601.2g: what `player` can reach by using any of `sources`, with `other_mana`
    /// that no source has to be used for.
    pub(super) fn reach(
        state: &GameState,
        player: PlayerId,
        sources: Vec<ManaSourceYield>,
        other_mana: u32,
        gained: GainedLife,
        life_use: LifeUse,
    ) -> Self {
        let starting_life = super::players::team_life_sum(state, player);
        let life_can_run_out = life_use == LifeUse::PaysCost
            || sources
                .iter()
                .map(|source| most_life_paid(state, player, source))
                .sum::<i64>()
                > starting_life;
        let mut start = Funds {
            life: starting_life,
            mana: other_mana,
            life_for_symbols: starting_life,
        };
        let mut choices: Vec<Vec<SourceUse>> = Vec::new();
        // The board after the gains counted so far, so two sources that use up the same
        // object ("Sacrifice a creature") don't both gain.
        let mut board = Cow::Borrowed(state);
        for source in &sources {
            let uses = if life_can_run_out && source_changes_life(state, source) {
                source_uses(state, player, source, &mut board)
            } else {
                Vec::new()
            };
            if uses
                .iter()
                .any(|used| used.life_change != 0 || used.life_paid != 0)
            {
                choices.push(uses);
            } else {
                start.mana = start.mana.saturating_add(source.most_mana());
            }
        }
        // Gains come first, then life paid, then damage and other losses: the order in which
        // the most sources can be used (CR 119.4 asks only a payment to be covered).
        choices.sort_by_key(|uses| {
            if uses.iter().any(|used| used.life_change > 0) {
                0
            } else if uses.iter().any(|used| used.life_paid > 0) {
                1
            } else {
                2
            }
        });
        let mut funds = vec![start];
        for uses in &choices {
            let mut next = funds.clone();
            next.extend(funds.iter().flat_map(|had| {
                uses.iter()
                    .filter(|used| used.life_paid == 0 || used.life_paid <= had.life)
                    .map(|used| {
                        let new_life = had.life.saturating_add(used.life_change);
                        Funds {
                            life: new_life,
                            mana: had.mana.saturating_add(used.mana),
                            life_for_symbols: match gained {
                                GainedLife::Spendable => new_life,
                                GainedLife::TooLate => starting_life.min(new_life),
                            },
                        }
                    })
            }));
            funds = unbeaten(next);
        }
        Self { funds }
    }

    /// CR 119.4 + CR 601.2h: whether one choice of sources pays `other_life` and the mana that
    /// `least_mana` asks for, given how many symbols the life left can pay at 2 each.
    pub(super) fn covers(&self, other_life: i64, least_mana: impl Fn(u32) -> Option<u32>) -> bool {
        self.funds.iter().any(|funds| {
            (other_life == 0 || other_life <= funds.life)
                && least_mana(symbols_paid_by(
                    funds.life_for_symbols.saturating_sub(other_life),
                ))
                .is_some_and(|mana| mana <= funds.mana)
        })
    }

    /// The most mana left for {X} after the mana that `least_mana` asks for, as in
    /// [`Self::covers`].
    pub(super) fn most_spare_mana(&self, least_mana: impl Fn(u32) -> u32) -> u32 {
        self.funds.iter().fold(0, |most, funds| {
            most.max(
                funds
                    .mana
                    .saturating_sub(least_mana(symbols_paid_by(funds.life_for_symbols))),
            )
        })
    }
}

/// CR 107.4f: how many symbols `life` pays at 2 each.
fn symbols_paid_by(life: i64) -> u32 {
    u32::try_from(life.max(0) / 2).unwrap_or(u32::MAX)
}

/// Drops each entry that another matches or beats in both life and mana.
fn unbeaten(mut funds: Vec<Funds>) -> Vec<Funds> {
    funds.sort_unstable_by_key(|funds| std::cmp::Reverse((funds.mana, funds.life)));
    let mut most_life = None;
    funds.retain(|funds| {
        let kept = most_life.is_none_or(|life| funds.life > life);
        if kept {
            most_life = Some(funds.life);
        }
        kept
    });
    funds
}

/// CR 119.4: the life `cost` makes `player` pay.
pub(super) fn life_paid_for(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    cost: &AbilityCost,
) -> i64 {
    match cost {
        AbilityCost::PayLife { amount } => {
            i64::from(super::quantity::resolve_quantity(state, amount, player, source_id).max(0))
        }
        AbilityCost::Composite { costs } => costs
            .iter()
            .map(|cost| life_paid_for(state, player, source_id, cost))
            .sum(),
        _ => 0,
    }
}

fn source_ability(
    state: &GameState,
    source_id: ObjectId,
    index: usize,
) -> Option<&AbilityDefinition> {
    state.objects.get(&source_id)?.abilities.get(index)
}

fn ability_life_paid(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    index: usize,
) -> i64 {
    source_ability(state, source_id, index)
        .and_then(|ability| ability.cost.as_ref())
        .map_or(0, |cost| life_paid_for(state, player, source_id, cost))
}

fn most_life_paid(state: &GameState, player: PlayerId, source: &ManaSourceYield) -> i64 {
    source.abilities.iter().fold(0, |most, &(index, _)| {
        most.max(ability_life_paid(state, player, source.id, index))
    })
}

fn source_changes_life(state: &GameState, source: &ManaSourceYield) -> bool {
    source.abilities.iter().any(|&(index, _)| {
        source_ability(state, source.id, index).is_some_and(mana_ability_can_change_life)
    })
}

/// CR 119.3 + CR 120.3a: whether activating `ability` can change its controller's life total.
/// [`activate_for_mana`] measures by how much, so an ability that only changes another
/// player's (Grove of the Burnwillows) may answer true.
fn mana_ability_can_change_life(ability: &AbilityDefinition) -> bool {
    fn cost_pays_life(cost: &AbilityCost) -> bool {
        match cost {
            AbilityCost::PayLife { .. } => true,
            AbilityCost::Composite { costs } => costs.iter().any(cost_pays_life),
            _ => false,
        }
    }
    fn effect_changes_life(ability: &AbilityDefinition) -> bool {
        matches!(
            &*ability.effect,
            Effect::GainLife { .. }
                | Effect::LoseLife { .. }
                | Effect::DealDamage { .. }
                | Effect::DamageEachPlayer { .. }
        ) || ability
            .sub_ability
            .as_deref()
            .is_some_and(effect_changes_life)
            || ability
                .else_ability
                .as_deref()
                .is_some_and(effect_changes_life)
    }
    ability.cost.as_ref().is_some_and(cost_pays_life) || effect_changes_life(ability)
}

/// Each way to use `source`, measured on `board`, which then keeps its largest gain.
fn source_uses(
    state: &GameState,
    player: PlayerId,
    source: &ManaSourceYield,
    board: &mut Cow<'_, GameState>,
) -> Vec<SourceUse> {
    let mut largest_gain: Option<(i64, GameState)> = None;
    let mut uses: Vec<SourceUse> = Vec::with_capacity(source.abilities.len() + 1);
    for &(index, mana) in &source.abilities {
        let life_paid = ability_life_paid(state, player, source.id, index);
        let changes_life =
            source_ability(state, source.id, index).is_some_and(mana_ability_can_change_life);
        let life_change = if !changes_life {
            0
        } else if let Some((after, change)) = activate_for_mana(board, player, source.id, index) {
            if change > 0 && largest_gain.as_ref().is_none_or(|(most, _)| change > *most) {
                largest_gain = Some((change, after));
            }
            change
        } else {
            // An earlier gain used up what this one needs, or it asks for a choice that says
            // nothing about life. Its loss still counts and its gain doesn't.
            activate_for_mana(state, player, source.id, index)
                .map_or(-life_paid, |(_, change)| change.min(0))
        };
        uses.push(SourceUse {
            mana,
            life_paid,
            life_change,
        });
    }
    if source.tap_payment > 0 {
        uses.push(SourceUse {
            mana: source.tap_payment,
            life_paid: 0,
            life_change: 0,
        });
    }
    if let Some((_, after)) = largest_gain {
        *board = Cow::Owned(after);
    }
    uses
}

/// CR 605.3b + CR 119.3: `board` once `player` has activated this mana ability through the
/// real mana-ability authority, and by how much their life total changed, replacements
/// included (CR 614.6, Tainted Remedy). `None` when it can't be activated there or stops for
/// a choice other than a color.
fn activate_for_mana(
    board: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    index: usize,
) -> Option<(GameState, i64)> {
    let ability = source_ability(board, source_id, index)?.clone();
    if !super::mana_abilities::can_activate_mana_ability_now(
        board, player, source_id, index, &ability,
    ) {
        return None;
    }
    crate::game::perf_counters::record_state_clone_for_legality();
    let mut after = board.clone();
    let events = &mut Vec::new();
    let mut waiting = super::mana_abilities::activate_mana_ability_on_copy(
        &mut after,
        source_id,
        player,
        index,
        &ability,
        events,
        ManaAbilityResume::Priority,
        None,
    )
    .ok()?;
    // CR 605.3b: the cost is already paid here, and the life doesn't depend on the color.
    if let WaitingFor::ChooseManaColor {
        choice,
        context: ManaChoiceContext::ManaAbility(pending),
        ..
    } = &waiting
    {
        let chosen = first_mana_choice(choice)?;
        waiting = super::mana_abilities::handle_choose_mana_color(
            &mut after, pending, choice, chosen, events,
        )
        .ok()?;
    }
    if !matches!(waiting, WaitingFor::Priority { .. }) {
        return None;
    }
    after.waiting_for = board.waiting_for.clone();
    let change = super::players::team_life_sum(&after, player)
        - super::players::team_life_sum(board, player);
    Some((after, change))
}

/// The first legal answer to a mana color prompt; `None` when it has no option.
fn first_mana_choice(prompt: &ManaChoicePrompt) -> Option<ManaChoice> {
    match prompt {
        ManaChoicePrompt::SingleColor { options } => {
            options.first().copied().map(ManaChoice::SingleColor)
        }
        ManaChoicePrompt::Combination { options } => {
            options.first().cloned().map(ManaChoice::Combination)
        }
        ManaChoicePrompt::AnyCombination { count, options } => options
            .first()
            .map(|color| ManaChoice::Combination(vec![*color; *count])),
    }
}
