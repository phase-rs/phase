//! Judging an attack as a set.
//!
//! `combat_ai` judges each attacker alone against every blocker, so one blocker
//! refuses a whole army. [`plan_group_attack`] adds refused attackers back when the
//! defender's blockers, each used only as often as it may block (CR 509.1a), leave
//! the wider attack worth more than the one already chosen. It never removes an
//! attacker. [`price_attack`] prices any attack the same way, so that free-for-all
//! attacks at different players can be compared. [`held_to_guard_crown`] is the other
//! direction: it only keeps attackers home, to stop an opponent from taking the
//! monarchy (CR 725.2).

use std::collections::{HashMap, HashSet};

use engine::game::combat::{
    block_capacity, compute_attack_tax, creatures_not_held_by_defender, AttackTarget,
};
use engine::game::combat_damage::combat_damage_amount;
use engine::game::commander::commander_lethal_headroom;
use engine::game::effects::deal_damage::CombatDamageForecast;
use engine::game::functioning_abilities::{active_static_definitions, active_trigger_definitions};
use engine::game::game_object::GameObject;
use engine::game::object_reads::Reader;
use engine::types::ability::TargetFilter;
use engine::types::game_state::GameState;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::player::PlayerId;
use engine::util::Deadline;

use crate::combat_ai::{
    assigned_damage, commander_attack_finishes, latent_block, latent_blockers,
    latent_body_can_block, player_damage_prevented, real_block, sum_power,
    untapped_creature_blockers, BlockLegalitySlices, DefenderBlock, OFF_CLOCK_TURNS,
};
use crate::config::AiProfile;
use crate::eval::{evaluate_creature, evaluate_creature_intrinsic};

/// Most `sizes x attackers x blockers` one group judgement may walk, and most
/// `threats x guards x attackers` one guard judgement may. It covers 40 tokens into 40
/// blockers.
const GROUP_WORK_LIMIT: usize = 65_536;

/// CR 725.2: the monarch draws a card at their end step. In `evaluate_creature`
/// units, where a plain card's body (Grizzly Bears) is worth 2 x 1.5 + 2.
pub(crate) const MONARCH_CARD_VALUE: f64 = 5.0;

#[cfg(test)]
thread_local! {
    /// Attacker/blocker exchanges the group step has priced.
    pub(crate) static GROUP_PAIRS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// One attack to judge. Ids only: legality and exchanges are worked out after the
/// cheap checks.
pub(crate) struct GroupAttackInput<'a> {
    pub(crate) opponents: &'a [PlayerId],
    pub(crate) defender: PlayerId,
    pub(crate) profile: &'a AiProfile,
    pub(crate) slices: &'a BlockLegalitySlices<'a>,
    /// The defender's untapped creatures.
    pub(crate) blockers: &'a [ObjectId],
    /// The attackers already chosen.
    pub(crate) attacking: &'a [ObjectId],
    /// The legal attackers that were not chosen.
    pub(crate) refused: Vec<ObjectId>,
    /// What the added attackers must earn, over the attack already chosen.
    pub(crate) floor: f64,
    pub(crate) deadline: Deadline,
}

/// An attacker of the set, with every creature that could block it.
struct GroupAttacker {
    id: ObjectId,
    value: f64,
    /// Damage to the defender if unblocked.
    open: i32,
    possible_blockers: Vec<ObjectId>,
}

/// One block the defender would make, by index into the attackers.
struct GroupBlock {
    attacker: usize,
    blocker: ObjectId,
    /// Damage kept from the defender.
    stopped: i32,
    /// The attacker's value, if it dies.
    lost: f64,
    /// The blocker's value, if it dies.
    killed: f64,
}

impl GroupBlock {
    /// What the block costs the attacking player.
    fn weight(&self) -> f64 {
        f64::from(self.stopped) + self.lost - self.killed
    }
}

/// CR 509.1a: what an attack is expected to do if each blocker is used only as often
/// as it may block. Losses are in `evaluate_creature` units.
pub(crate) struct AttackPrice {
    pub(crate) damage: i32,
    /// Damage if nothing is blocked.
    pub(crate) open_damage: i32,
    pub(crate) own_losses: f64,
    pub(crate) opposing_losses: f64,
    /// Unblocked damage of the attackers that die, missing from the next attack.
    lost_damage: i32,
    /// Damage dealt whatever is blocked: the largest attackers count as stopped, as many
    /// as the blockers have room for. Evasion, trample and menace would only add to it.
    sure_damage: i32,
    /// CR 725.2: a creature connects with the monarch whatever is blocked.
    pub(crate) takes_crown: bool,
}

impl AttackPrice {
    fn net(&self) -> f64 {
        let crown = if self.takes_crown {
            MONARCH_CARD_VALUE
        } else {
            0.0
        };
        f64::from(self.damage) + self.opposing_losses - self.own_losses + crown
    }

    /// CR 704.5a: does the attack kill a player at `life` whatever is blocked?
    pub(crate) fn surely_kills(&self, life: i32) -> bool {
        life > 0 && self.sure_damage >= life
    }
}

/// The attackers [`plan_group_attack`] adds, and the price of the whole attack.
pub(crate) struct GroupAttack {
    pub(crate) joining: Vec<ObjectId>,
    pub(crate) price: AttackPrice,
}

/// Every block worth making against a list of attackers, to price any prefix of it.
struct BlockPairs {
    attackers: Vec<GroupAttacker>,
    /// Costliest first.
    blocks: Vec<GroupBlock>,
    /// How many attackers each blocker may block; `None` is any number.
    capacity: HashMap<ObjectId, Option<u32>>,
    defends_crown: bool,
}

/// The price of sending exactly `attackers` at `defender`, whose untapped creatures are
/// `blockers`. `None` if a block or a damage amount can't be worked out.
pub(crate) fn price_attack(
    state: &GameState,
    defender: PlayerId,
    slices: &BlockLegalitySlices<'_>,
    blockers: &[ObjectId],
    attackers: &[ObjectId],
) -> Option<AttackPrice> {
    let mut damage = CombatDamageForecast::new(state);
    let attackers = attackers
        .iter()
        .map(|&id| group_attacker(state, &mut damage, defender, id))
        .collect::<Option<Vec<_>>>()?;
    let count = attackers.len();
    let latent = latent_blockers(state, defender);
    let pairs = BlockPairs::new(
        state,
        &mut damage,
        defender,
        slices,
        blockers,
        &latent,
        attackers,
    )?;
    Some(pairs.price(count))
}

/// CR 509.1a: the refused attackers worth sending together with `attacking` at
/// `defender`, if each of its blockers can stop only as many of them as it may block.
pub(crate) fn plan_group_attack(
    state: &GameState,
    player: PlayerId,
    input: GroupAttackInput<'_>,
) -> Option<GroupAttack> {
    let GroupAttackInput {
        opponents,
        defender,
        profile,
        slices,
        blockers,
        attacking,
        mut refused,
        floor,
        deadline,
    } = input;
    refused.retain(|&id| may_join(state, defender, id));
    if refused.is_empty() {
        return None;
    }
    let swing_back = swing_back(state, player, opponents, defender, profile)?;

    let latent = latent_blockers(state, defender);
    let work = refused
        .len()
        .saturating_mul(attacking.len() + refused.len())
        .saturating_mul(blockers.len() + latent.len());
    if work > GROUP_WORK_LIMIT || deadline.expired() {
        return None;
    }
    // CR 508.1h: `plan_attack_tax` drops the weakest creatures from an attack it can't
    // pay for in full, which could leave only the part that loses.
    let taxed: Vec<_> = refused
        .iter()
        .map(|&id| (id, AttackTarget::Player(defender)))
        .collect();
    if compute_attack_tax(state, &taxed).is_some() {
        return None;
    }

    // A forecast of its own, so its probes don't come out of the caller's budget.
    let mut damage = CombatDamageForecast::new(state);
    let mut attackers = Vec::with_capacity(attacking.len() + refused.len());
    for &id in attacking {
        attackers.push(group_attacker(state, &mut damage, defender, id)?);
    }
    let mut joining = Vec::with_capacity(refused.len());
    for id in refused {
        let attacker = group_attacker(state, &mut damage, defender, id)?;
        if attacker.open > 0 {
            joining.push(attacker);
        }
    }
    joining.sort_by(|a, b| a.value.total_cmp(&b.value).then(a.id.cmp(&b.id)));
    attackers.extend(joining);

    let pairs = BlockPairs::new(
        state,
        &mut damage,
        defender,
        slices,
        blockers,
        &latent,
        attackers,
    )?;
    let life = state.players[defender.0 as usize].life;
    let start = pairs.price(attacking.len());
    // A certain kill comes before any price, and more attackers than it needs would only
    // tap. In a two-player game `adversarial_swarm_witness` has already looked for the
    // kill. A larger game that is down to one opponent keeps the plain price.
    let kills = |price: &AttackPrice| opponents.len() > 1 && price.surely_kills(life);
    if kills(&start) {
        return None;
    }

    let rank = |price: &AttackPrice| (kills(price), price.net());
    let mut best: Option<(usize, AttackPrice)> = None;
    for count in attacking.len() + 1..=pairs.attackers.len() {
        let price = pairs.price(count);
        if best
            .as_ref()
            .is_some_and(|(_, best)| rank(&price) <= rank(best))
        {
            continue;
        }
        if swing_back.leaves_time_for(&price, life) {
            best = Some((count, price));
        }
    }
    let (count, price) = best?;
    (kills(&price) || price.net() - start.net() > floor).then(|| GroupAttack {
        joining: pairs.attackers[attacking.len()..count]
            .iter()
            .map(|attacker| attacker.id)
            .collect(),
        price,
    })
}

/// Whether `id` can be risked at the price of its body. A commander can't (CR 903.8),
/// nor a creature whose abilities serve more than itself: `evaluate_creature` prices
/// stats and keywords only, so a mana creature, a lord or a Soul Warden would be
/// thrown away too cheaply.
fn may_join(state: &GameState, defender: PlayerId, id: ObjectId) -> bool {
    let Some(object) = state.objects.get(&id) else {
        return false;
    };
    !object.is_commander
        && assigned_damage(object) > 0
        && object.abilities.is_empty()
        && !player_damage_prevented(state, defender, id)
        && active_static_definitions(state, object)
            .all(|def| matches!(def.affected, None | Some(TargetFilter::SelfRef)))
        && active_trigger_definitions(state, object)
            .all(|trigger| trigger.definition.valid_card == Some(TargetFilter::SelfRef))
}

/// How long the opponents need to kill the AI.
struct SwingBack {
    life: i32,
    /// The summed power of every opponent.
    power: i32,
    /// The fewest turns in which that power or one commander kills (`u32::MAX` if
    /// neither can).
    clock: u32,
    /// `power` without the defender's: what still swings once the defender is dead.
    rest: i32,
    /// `clock` for the commanders of those other opponents alone.
    rest_commander_clock: u32,
}

impl SwingBack {
    /// Is the AI still alive when repeating the attack has killed a defender at `life`,
    /// and after the others' next swing? The defender doesn't swing on the turn it dies,
    /// but they do.
    fn leaves_time_for(&self, attack: &AttackPrice, life: i32) -> bool {
        if self.clock >= OFF_CLOCK_TURNS {
            return true;
        }
        kills_within(life, attack.damage, attack.lost_damage, self.clock).is_some_and(|turns| {
            let taken = i64::from(self.power) * i64::from(turns - 1) + i64::from(self.rest);
            taken < i64::from(self.life) && turns < self.rest_commander_clock
        })
    }
}

/// CR 704.5a + CR 903.10a: `None` if one swing by every opponent could kill `player`.
/// Tapped creatures count, since they untap first (CR 502.3), and blockers left at home
/// don't.
fn swing_back(
    state: &GameState,
    player: PlayerId,
    opponents: &[PlayerId],
    defender: PlayerId,
    profile: &AiProfile,
) -> Option<SwingBack> {
    let life = state.players[player.0 as usize].life;
    let mut power = 0;
    let mut rest = 0;
    let mut clock = u32::MAX;
    let mut rest_commander_clock = u32::MAX;
    for &opponent in opponents {
        let attackers = creatures_not_held_by_defender(state, opponent);
        let swing = sum_power(state, &attackers);
        power += swing;
        if opponent != defender {
            rest += swing;
        }
        for id in attackers {
            let Some(headroom) = commander_lethal_headroom(state, player, id) else {
                continue;
            };
            let damage = combat_damage_amount(state.objects.get(&id)?);
            if damage >= headroom {
                return None;
            }
            if damage > 0 {
                let turns = headroom.div_ceil(damage);
                clock = clock.min(turns);
                if opponent != defender {
                    rest_commander_clock = rest_commander_clock.min(turns);
                }
            }
        }
    }
    if f64::from(life) <= f64::from(power) * profile.stabilize_bias.max(1.0) {
        return None;
    }
    if power > 0 {
        clock = clock.min(life.unsigned_abs().div_ceil(power.unsigned_abs()));
    }
    Some(SwingBack {
        life,
        power,
        clock,
        rest,
        rest_commander_clock,
    })
}

fn group_attacker(
    state: &GameState,
    damage: &mut CombatDamageForecast<'_>,
    defender: PlayerId,
    id: ObjectId,
) -> Option<GroupAttacker> {
    Some(GroupAttacker {
        id,
        value: evaluate_creature(state, id),
        open: open_damage(state, damage, defender, id)?,
        possible_blockers: Vec::new(),
    })
}

/// The damage `id` deals `defender` if unblocked.
fn open_damage(
    state: &GameState,
    damage: &mut CombatDamageForecast<'_>,
    defender: PlayerId,
    id: ObjectId,
) -> Option<i32> {
    if player_damage_prevented(state, defender, id) {
        Some(0)
    } else {
        damage.damage_to_defender(id, &[])
    }
}

/// CR 704.5a + CR 903.10a: could the attack kill `defender` if nothing is blocked, by its
/// summed damage or by one commander's? Read by power if a damage amount can't be worked
/// out.
fn may_kill(
    state: &GameState,
    damage: &mut CombatDamageForecast<'_>,
    defender: PlayerId,
    attacking: &[ObjectId],
) -> bool {
    let life = state.players[defender.0 as usize].life;
    let open: Option<Vec<i32>> = attacking
        .iter()
        .map(|&id| open_damage(state, damage, defender, id))
        .collect();
    let Some(open) = open else {
        return sum_power(state, attacking) >= life;
    };
    open.iter().sum::<i32>() >= life
        || attacking
            .iter()
            .zip(&open)
            .any(|(&id, &open)| commander_attack_finishes(state, defender, id, open))
}

/// `exchange` as one block of the set, with `through` damage still reaching the defender.
fn group_block(
    index: usize,
    attacker: &GroupAttacker,
    blocker: ObjectId,
    through: i32,
    exchange: &DefenderBlock,
) -> GroupBlock {
    GroupBlock {
        attacker: index,
        blocker,
        stopped: attacker.open - through.clamp(0, attacker.open),
        lost: if exchange.attacker_survives {
            0.0
        } else {
            attacker.value
        },
        killed: if exchange.kills_blocker {
            exchange.blocker_value
        } else {
            0.0
        },
    }
}

impl BlockPairs {
    fn new(
        state: &GameState,
        damage: &mut CombatDamageForecast<'_>,
        defender: PlayerId,
        slices: &BlockLegalitySlices<'_>,
        blockers: &[ObjectId],
        latent: &[GameObject],
        mut attackers: Vec<GroupAttacker>,
    ) -> Option<Self> {
        let mut capacity: HashMap<ObjectId, Option<u32>> = blockers
            .iter()
            .filter_map(|id| state.objects.get(id))
            .map(|blocker| (blocker.id, block_capacity(state, blocker)))
            .collect();
        capacity.extend(latent.iter().map(|body| (body.id, Some(1))));

        let mut blocks = Vec::new();
        for (index, attacker) in attackers.iter_mut().enumerate() {
            let object = state.objects.get(&attacker.id)?;
            let tramples = object.has_keyword(&Keyword::Trample);
            attacker.possible_blockers = slices.legal_blockers(state, blockers, attacker.id);
            for &blocker in &attacker.possible_blockers {
                let exchange = real_block(
                    damage,
                    state.objects.get(&blocker)?,
                    object,
                    attacker.value,
                    evaluate_creature(state, blocker),
                )
                .ok()?;
                // CR 702.19b: only a trampler gets damage past its blocker.
                let through = if tramples && attacker.open > 0 {
                    damage.damage_to_defender(attacker.id, &[blocker])?
                } else {
                    0
                };
                blocks.push(group_block(index, attacker, blocker, through, &exchange));
            }
            for body in latent {
                if !latent_body_can_block(body, object) {
                    continue;
                }
                let exchange = latent_block(state, damage, body, object, attacker.value).ok()?;
                // The engine's forecast would read the land, which has no toughness yet.
                let through = if tramples {
                    attacker.open - body.toughness(Reader::Outside).unwrap_or(0)
                } else {
                    0
                };
                blocks.push(group_block(index, attacker, body.id, through, &exchange));
                attacker.possible_blockers.push(body.id);
            }
        }
        #[cfg(test)]
        GROUP_PAIRS.with(|pairs| pairs.set(pairs.get() + blocks.len()));
        // A rational defender doesn't make a block that costs the attacker nothing.
        blocks.retain(|block| block.weight() > 0.0);
        blocks.sort_by(|a, b| {
            b.weight()
                .total_cmp(&a.weight())
                .then(a.attacker.cmp(&b.attacker))
                .then(a.blocker.cmp(&b.blocker))
        });
        Some(Self {
            attackers,
            blocks,
            capacity,
            defends_crown: state.monarch == Some(defender),
        })
    }

    /// CR 509.1a: price the first `count` attackers against the defender's costliest
    /// blocks.
    fn price(&self, count: usize) -> AttackPrice {
        let attackers = &self.attackers[..count];
        let open_damage: i32 = attackers.iter().map(|attacker| attacker.open).sum();
        let mut damage = open_damage;
        let mut lost_damage = 0;
        let mut own_losses = 0.0;
        let mut opposing_losses = 0.0;
        let mut blocked = vec![false; count];
        let mut used: HashMap<ObjectId, u32> = HashMap::new();
        let mut dead = HashSet::new();
        for block in &self.blocks {
            if blocked.get(block.attacker).is_none_or(|&blocked| blocked) {
                continue;
            }
            let used = used.entry(block.blocker).or_default();
            if self.capacity[&block.blocker].is_some_and(|limit| *used >= limit) {
                continue;
            }
            *used += 1;
            blocked[block.attacker] = true;
            damage -= block.stopped;
            own_losses += block.lost;
            if block.killed > 0.0 && dead.insert(block.blocker) {
                opposing_losses += block.killed;
            }
            if block.lost > 0.0 {
                lost_damage += attackers[block.attacker].open;
            }
        }

        let stoppable = summed_capacity(self.capacity.values().copied()) as usize;
        let mut open: Vec<i32> = attackers.iter().map(|attacker| attacker.open).collect();
        open.sort_unstable_by_key(|&open| std::cmp::Reverse(open));
        AttackPrice {
            damage,
            open_damage,
            own_losses,
            opposing_losses,
            lost_damage,
            sure_damage: open.iter().skip(stoppable).sum(),
            // CR 725.2: whoever's creature deals combat damage to the monarch takes the
            // crown.
            takes_crown: self.defends_crown
                && one_must_connect(
                    attackers
                        .iter()
                        .filter(|attacker| attacker.open > 0)
                        .map(|attacker| attacker.possible_blockers.as_slice()),
                    |id| self.capacity[&id],
                ),
        }
    }
}

/// The attack, of at most `turns`, that brings the damage to `life`, if each is weaker
/// than the last by the creatures lost.
fn kills_within(life: i32, damage: i32, lost_damage: i32, turns: u32) -> Option<u32> {
    let (damage, lost_damage) = (i64::from(damage), i64::from(lost_damage));
    let mut dealt = 0;
    (1..=turns).find(|&turn| {
        dealt += (damage - i64::from(turn - 1) * lost_damage).max(0);
        dealt >= i64::from(life)
    })
}

/// How many attackers blockers with these limits can block together (CR 509.1a).
fn summed_capacity(limits: impl IntoIterator<Item = Option<u32>>) -> u32 {
    limits.into_iter().fold(0, |total: u32, limit| {
        total.saturating_add(limit.unwrap_or(u32::MAX))
    })
}

/// CR 509.1a: does at least one of these attackers connect whatever the other side
/// blocks? True if one has no possible blocker, or if they outnumber the attackers
/// its blockers can stop. `possible_blockers` has one list per attacker.
fn one_must_connect<'a>(
    possible_blockers: impl IntoIterator<Item = &'a [ObjectId]>,
    capacity: impl Fn(ObjectId) -> Option<u32>,
) -> bool {
    let mut attackers = 0;
    let mut blockers = HashSet::new();
    for possible in possible_blockers {
        if possible.is_empty() {
            return true;
        }
        attackers += 1;
        blockers.extend(possible.iter().copied());
    }
    attackers > summed_capacity(blockers.into_iter().map(capacity))
}

/// CR 725.2: attackers to keep home so that no opposing creature connects next turn
/// and takes the crown from `player`. Empty when home is guarded anyway, can't be, or
/// when the attack may win or is worth more than the card. The attackers in `added`, which
/// the group step sent, are held before the others. Also empty above the work
/// limit or past `deadline`.
#[allow(clippy::too_many_arguments)] // one combat's facts; the inputs are independent
pub(crate) fn held_to_guard_crown(
    state: &GameState,
    player: PlayerId,
    opponents: &[PlayerId],
    defender: PlayerId,
    slices: &BlockLegalitySlices<'_>,
    attacking: &[ObjectId],
    mandatory: &[ObjectId],
    added: &[ObjectId],
    deadline: Deadline,
) -> Vec<ObjectId> {
    let mut damage = CombatDamageForecast::new(state);
    if attacking.is_empty() || may_kill(state, &mut damage, defender, attacking) {
        return Vec::new();
    }
    // CR 502.3: their tapped creatures untap before they attack.
    let threats: Vec<&GameObject> = opponents
        .iter()
        .flat_map(|&opponent| creatures_not_held_by_defender(state, opponent))
        .filter_map(|id| state.objects.get(&id))
        .filter(|object| assigned_damage(object) > 0)
        .collect();
    let team = untapped_creature_blockers(state, player);
    let work = threats
        .len()
        .saturating_mul(team.len())
        .saturating_mul(attacking.len());
    if work > GROUP_WORK_LIMIT || deadline.expired() {
        return Vec::new();
    }

    // A chump is no guard: the AI wouldn't make that block, so holding the creature
    // would lose both its damage and the crown.
    let guards: Vec<Vec<ObjectId>> = threats
        .iter()
        .map(|threat| {
            let threat_value = evaluate_creature_intrinsic(state, threat.id);
            slices
                .legal_blockers(state, &team, threat.id)
                .into_iter()
                .filter(|&id| {
                    state.objects.get(&id).is_some_and(|guard| {
                        real_block(
                            &mut damage,
                            guard,
                            threat,
                            threat_value,
                            evaluate_creature_intrinsic(state, id),
                        )
                        .is_ok_and(|block| block.defender_gain >= 0.0)
                    })
                })
                .collect()
        })
        .collect();

    let guarded = |away: &[ObjectId]| {
        let home: Vec<Vec<ObjectId>> = guards
            .iter()
            .map(|guards| {
                let mut guards = guards.clone();
                guards.retain(|id| !away.contains(id));
                guards
            })
            .collect();
        !one_must_connect(home.iter().map(Vec::as_slice), |id| {
            state
                .objects
                .get(&id)
                .map_or(Some(0), |guard| block_capacity(state, guard))
        })
    };
    // Not even with everybody at home.
    if !guarded(&[]) {
        return Vec::new();
    }

    // CR 702.20b: a vigilant attacker is still home.
    let mut away: Vec<ObjectId> = attacking
        .iter()
        .copied()
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|object| !object.has_keyword(&Keyword::Vigilance))
        })
        .collect();
    // One that is worth the card on its own is never held.
    let mut holdable: Vec<ObjectId> = away
        .iter()
        .copied()
        .filter(|id| {
            !mandatory.contains(id)
                && f64::from(sum_power(state, &[*id])) < MONARCH_CARD_VALUE
                && guards.iter().any(|guards| guards.contains(id))
        })
        .collect();
    holdable.sort_by_key(|id| (!added.contains(id), sum_power(state, &[*id]), *id));
    let mut held = Vec::new();
    for id in holdable {
        if guarded(&away) {
            break;
        }
        away.retain(|&other| other != id);
        held.push(id);
    }
    if !guarded(&away) {
        return Vec::new();
    }
    // Release the ones that turned out not to be needed, last held first.
    for id in held.clone().into_iter().rev() {
        away.push(id);
        if guarded(&away) {
            held.retain(|&other| other != id);
        } else {
            away.pop();
        }
    }
    if f64::from(sum_power(state, &held)) < MONARCH_CARD_VALUE {
        held
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::game::scenario::{GameScenario, P0, P1};
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::zones::Zone;

    /// Real cards on both sides, with the ids of P0's and of P1's.
    fn board(mine: &[&str], theirs: &[&str]) -> (GameState, Vec<ObjectId>, Vec<ObjectId>) {
        let db = crate::test_support::shared_integration_card_db();
        let mut scenario = GameScenario::new();
        let mut side = |player, names: &[&str]| {
            names
                .iter()
                .map(|name| scenario.add_real_card(player, name, Zone::Battlefield, db))
                .collect::<Vec<_>>()
        };
        let mine = side(P0, mine);
        let theirs = side(P1, theirs);
        let mut state = scenario.build().state().clone();
        engine::game::layers::evaluate_layers(&mut state);
        (state, mine, theirs)
    }

    /// `plan_group_attack` with every one of P0's creatures refused.
    fn plan(
        board: &(GameState, Vec<ObjectId>, Vec<ObjectId>),
        deadline: Deadline,
    ) -> Option<Vec<ObjectId>> {
        plan_against(board, &[P1], &[], deadline).map(|group| group.joining)
    }

    /// `plan_group_attack` at P1 with `attacking` sent and the rest of P0's refused.
    fn plan_against(
        (state, mine, theirs): &(GameState, Vec<ObjectId>, Vec<ObjectId>),
        opponents: &[PlayerId],
        attacking: &[ObjectId],
        deadline: Deadline,
    ) -> Option<GroupAttack> {
        let mut refused = mine.clone();
        refused.retain(|id| !attacking.contains(id));
        plan_group_attack(
            state,
            P0,
            GroupAttackInput {
                opponents,
                defender: P1,
                profile: &AiProfile::default(),
                slices: &BlockLegalitySlices::collect(state),
                blockers: theirs,
                attacking,
                refused,
                floor: 0.0,
                deadline,
            },
        )
    }

    /// `attackers` and `blocks` against one blocker, 100, with room for `limit`.
    fn against_one_blocker(
        attackers: Vec<GroupAttacker>,
        blocks: Vec<GroupBlock>,
        limit: Option<u32>,
    ) -> AttackPrice {
        let count = attackers.len();
        BlockPairs {
            attackers,
            blocks,
            capacity: HashMap::from([(ObjectId(100), limit)]),
            defends_crown: false,
        }
        .price(count)
    }

    /// CR 509.1a + CR 101.1: a blocker with room for two attackers stops two.
    #[test]
    fn a_blocker_stops_as_many_attackers_as_it_may_block() {
        let blocker = ObjectId(100);
        let attackers = || -> Vec<GroupAttacker> {
            (0..4)
                .map(|id| GroupAttacker {
                    id: ObjectId(id),
                    value: 2.5,
                    open: 1,
                    possible_blockers: vec![blocker],
                })
                .collect()
        };
        let blocks = || -> Vec<GroupBlock> {
            (0..4)
                .map(|attacker| GroupBlock {
                    attacker,
                    blocker,
                    stopped: 1,
                    lost: 2.5,
                    killed: 0.0,
                })
                .collect()
        };
        for (limit, damage, lost_damage) in [(Some(1), 3, 1), (Some(2), 2, 2), (None, 0, 4)] {
            let price = against_one_blocker(attackers(), blocks(), limit);
            assert_eq!(
                (price.damage, price.lost_damage, price.sure_damage),
                (damage, lost_damage, damage),
                "limit {limit:?}"
            );
        }
    }

    /// A creature dies once however many attackers it blocks.
    #[test]
    fn a_blocker_that_dies_is_credited_once() {
        let blocker = ObjectId(100);
        let attackers: Vec<GroupAttacker> = (0..2)
            .map(|id| GroupAttacker {
                id: ObjectId(id),
                value: 5.0,
                open: 2,
                possible_blockers: vec![blocker],
            })
            .collect();
        let blocks: Vec<GroupBlock> = (0..2)
            .map(|attacker| GroupBlock {
                attacker,
                blocker,
                stopped: 2,
                lost: 5.0,
                killed: 6.0,
            })
            .collect();
        let price = against_one_blocker(attackers, blocks, None);
        assert_eq!(price.net(), 6.0 - 10.0);
    }

    /// CR 702.111b: a lone creature can't block an attacker with menace.
    #[test]
    fn a_menace_attacker_has_no_lone_blocker() {
        let mut scenario = GameScenario::new();
        let menace = scenario
            .add_creature(P0, "Menace attacker", 2, 2)
            .with_keyword(Keyword::Menace)
            .id();
        let plain = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let blockers = [
            scenario.add_creature(P1, "Grizzly Bears", 2, 2).id(),
            scenario.add_creature(P1, "Grizzly Bears", 2, 2).id(),
        ];
        let state = scenario.build().state().clone();
        let slices = BlockLegalitySlices::collect(&state);
        let legal = |pool: &[ObjectId], id| slices.legal_blockers(&state, pool, id);
        assert_eq!(legal(&blockers[..1], menace), []);
        assert_eq!(legal(&blockers[..1], plain), blockers[..1]);
        assert_eq!(legal(&blockers, menace), blockers);
    }

    /// The largest attackers count as stopped, one per blocker and one per latent body.
    #[test]
    fn sure_damage_leaves_out_the_largest_attackers() {
        let sure = |theirs: &[&str]| {
            let (state, mine, theirs) = board(
                &["Hill Giant", "Mons's Goblin Raiders", "Grizzly Bears"],
                theirs,
            );
            let slices = BlockLegalitySlices::collect(&state);
            let blockers = untapped_creature_blockers(&state, P1);
            assert!(blockers.iter().all(|id| theirs.contains(id)));
            price_attack(&state, P1, &slices, &blockers, &mine)
                .expect("a priced attack")
                .sure_damage
        };
        assert_eq!(sure(&[]), 6);
        assert_eq!(sure(&["Craw Wurm"]), 3);
        assert_eq!(sure(&["Mutavault", "Forest"]), 3, "a latent body");
        assert_eq!(sure(&["Craw Wurm", "Mutavault", "Forest"]), 1);
        assert_eq!(sure(&["Palace Guard"]), 0, "blocks any number");
    }

    /// The group search and `price_attack` agree on the same attack.
    #[test]
    fn a_group_is_priced_like_any_other_attack() {
        let board = board(&["Mons's Goblin Raiders"; 8], &["Grizzly Bears"]);
        let group = plan_against(&board, &[P1], &[], Deadline::none()).expect("a group");
        assert_eq!(group.joining.len(), 8);
        let (state, _, theirs) = &board;
        let slices = BlockLegalitySlices::collect(state);
        let price = price_attack(state, P1, &slices, theirs, &group.joining).expect("a price");
        let facts = |price: &AttackPrice| {
            (
                (price.damage, price.open_damage, price.lost_damage),
                (price.own_losses, price.opposing_losses, price.sure_damage),
            )
        };
        assert_eq!(facts(&group.price), facts(&price));
        assert_eq!(group.price.damage, 7);
    }

    /// CR 704.5a: with other opponents alive, nobody joins an attack that kills anyway.
    #[test]
    fn a_start_that_surely_kills_gets_no_group() {
        let mut board = board(&["Mons's Goblin Raiders"; 8], &["Grizzly Bears"]);
        let start = board.1[..3].to_vec();
        let joining = |board: &_| {
            plan_against(board, &[P1, PlayerId(2)], &start, Deadline::none())
                .map(|group| group.joining.len())
        };
        board.0.players.push(board.0.players[1].clone());
        assert_eq!(joining(&board), Some(5));
        board.0.players[1].life = 2;
        assert_eq!(joining(&board), None);
    }

    /// The block that made the first step refuse a creature still applies when it
    /// would be alone.
    #[test]
    fn a_lone_refused_attacker_never_joins() {
        let bodies = [
            "Mons's Goblin Raiders",
            "Grizzly Bears",
            "Hill Giant",
            "Craw Wurm",
        ];
        for attacker in bodies {
            for blocker in bodies {
                let (state, mine, theirs) = board(&[attacker], &[blocker]);
                let value = evaluate_creature(&state, mine[0]);
                let refused = real_block(
                    &mut CombatDamageForecast::new(&state),
                    &state.objects[&theirs[0]],
                    &state.objects[&mine[0]],
                    value,
                    evaluate_creature(&state, theirs[0]),
                )
                .is_ok_and(|block| block.defender_gain > 0.0);
                if refused {
                    let joining = plan(&(state, mine, theirs), Deadline::none());
                    assert_eq!(joining, None, "{attacker} into {blocker}");
                }
            }
        }
    }

    #[test]
    fn the_work_limit_and_the_deadline_decline_the_group() {
        let raiders = ["Mons's Goblin Raiders"; 300];
        let small = board(&raiders[..200], &["Grizzly Bears"]);
        assert_eq!(
            plan(&small, Deadline::none()).map(|ids| ids.len()),
            Some(200)
        );
        assert_eq!(plan(&small, Deadline::after(0)), None);
        assert_eq!(
            plan(&board(&raiders, &["Grizzly Bears"]), Deadline::none()),
            None
        );
    }

    /// CR 725.2: the Hill Giant is the one guard against the Bears.
    #[test]
    fn the_work_limit_and_the_deadline_hold_no_guard() {
        let held = |raiders: usize, deadline: Deadline| {
            let mut mine = vec!["Mons's Goblin Raiders"; raiders];
            mine.push("Hill Giant");
            let (mut state, mine, _) = board(&mine, &["Grizzly Bears"]);
            state.players[1].life = 1000;
            let slices = BlockLegalitySlices::collect(&state);
            let held =
                held_to_guard_crown(&state, P0, &[P1], P1, &slices, &mine, &[], &[], deadline);
            (held, mine[raiders])
        };
        let (small, giant) = held(200, Deadline::none());
        assert_eq!(small, [giant]);
        assert_eq!(held(200, Deadline::after(0)).0, []);
        assert_eq!(held(300, Deadline::none()).0, []);
    }

    /// Either creature could guard against the Raiders: the added one is
    /// held, unless its own attack is worth the card.
    #[test]
    fn an_added_guard_is_held_before_a_chosen_attacker() {
        for (added, held) in [("Hill Giant", 1), ("Craw Wurm", 0)] {
            let (state, mine, _) = board(&["Wind Drake", added], &["Mons's Goblin Raiders"]);
            let slices = BlockLegalitySlices::collect(&state);
            let guard = |added: &[ObjectId]| {
                held_to_guard_crown(
                    &state,
                    P0,
                    &[P1],
                    P1,
                    &slices,
                    &mine,
                    &[],
                    added,
                    Deadline::none(),
                )
            };
            assert_eq!(guard(&mine[1..]), [mine[held]], "{added} added");
            assert_eq!(guard(&[]), [mine[0]], "nothing added");
        }
    }

    #[test]
    fn kills_within_counts_the_attackers_lost_on_the_way() {
        assert_eq!(kills_within(20, 7, 1, 3), None, "7 + 6 + 5 = 18");
        assert_eq!(kills_within(20, 7, 1, 4), Some(4), "7 + 6 + 5 + 4 = 22");
        assert_eq!(
            kills_within(4, 2, 1, u32::from(u8::MAX)),
            None,
            "2 + 1, then nothing"
        );
        assert_eq!(kills_within(3, 2, 1, 2), Some(2));
    }

    /// The other opponents swing once more after the defender dies.
    #[test]
    fn a_kill_must_leave_the_ai_alive_after_the_others_swing() {
        let price = against_one_blocker(
            vec![GroupAttacker {
                id: ObjectId(0),
                value: 5.0,
                open: 14,
                possible_blockers: Vec::new(),
            }],
            Vec::new(),
            Some(1),
        );
        let survives = |life: i32, rest: i32, rest_commander_clock: u32| {
            SwingBack {
                life,
                power: 14,
                clock: life.unsigned_abs().div_ceil(14),
                rest,
                rest_commander_clock,
            }
            .leaves_time_for(&price, 20)
        };
        assert!(
            survives(20, 0, u32::MAX),
            "one opponent, dead in two attacks"
        );
        assert!(!survives(20, 12, u32::MAX), "14 + 12 of 20");
        assert!(survives(30, 12, u32::MAX), "14 + 12 of 30");
        assert!(!survives(30, 12, 2), "CR 903.10a: a commander kills in two");
        assert!(survives(30, 12, 3));
    }

    /// CR 509.1a: which attacks have a creature nothing can be made to stop.
    #[test]
    fn one_must_connect_when_blockers_run_out() {
        let blockers = [ObjectId(1), ObjectId(2)];
        let single = |_| Some(1);
        assert!(!one_must_connect([&blockers[..]; 2], single), "one each");
        assert!(
            one_must_connect([&blockers[..]; 3], single),
            "one more attacker"
        );
        assert!(
            !one_must_connect([&blockers[..]; 3], |_| Some(2)),
            "room for four"
        );
        assert!(
            !one_must_connect([&blockers[..]; 9], |_| None),
            "any number"
        );
        assert!(
            one_must_connect([&blockers[..], &[]], single),
            "unblockable"
        );
        assert!(
            !one_must_connect([&blockers[..1]], single),
            "a lone latent body"
        );
        assert!(!one_must_connect([], single), "nobody attacks");
    }
}
