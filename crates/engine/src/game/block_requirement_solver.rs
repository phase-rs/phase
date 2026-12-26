//! CR 509.1c: the block declaration that obeys the most requirements without
//! disobeying a restriction, found without listing any blocker's sets of
//! attackers. A creature that "can block any number of creatures" (Palace
//! Guard) has `2^N` of them against `N` attackers.
//!
//! The solver works on a plain model, so it never reads `GameState`. Each step
//! solves a relaxation exactly as a maximum-gain flow
//! (blocker -> offered pair -> attacker), which bounds every declaration still
//! open to it. The relaxation ignores blocker floors (menace), "blocked by all
//! or none" (Tromokratis), filtered "must be blocked by" requirements obeyed
//! twice, part of the distinct-blocker cap, and every restriction the model
//! doesn't know. The caller's `legal` check judges each answer, and a rejected
//! one is split into narrower steps that together cover every other declaration.

use std::collections::{HashSet, VecDeque};

/// One creature that may block. `capacity` is how many attackers it can block
/// (CR 509.1a); `any_block_gain` is how many requirements any block by it obeys.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct BlockerSeat {
    pub(super) capacity: u32,
    pub(super) any_block_gain: u32,
}

/// One attacker. `room` is how many more blockers its maximum admits and `floor`
/// how many more it needs if this declaration blocks it at all. `all_of` lists the
/// offered pairs that must then all be used. `owed` marks an attacker a teammate
/// has already blocked, so its floor and `all_of` bind from the start
/// (CR 805.10d). `any_blocker_gain` is how many requirements any offered blocker
/// obeys.
#[derive(Debug, Clone, Default)]
pub(super) struct AttackerSeat {
    pub(super) room: u32,
    pub(super) floor: u32,
    pub(super) all_of: Vec<usize>,
    pub(super) owed: bool,
    pub(super) any_blocker_gain: u32,
}

/// CR 805.10d: a creature of a teammate who hasn't declared yet. It can help
/// reach a floor, but its blocks are not part of this declaration.
#[derive(Debug, Clone, Default)]
pub(super) struct HelperSeat {
    pub(super) capacity: u32,
    pub(super) attackers: Vec<usize>,
}

/// CR 805.10d: creatures of one teammate that share a limit: `most` is how many
/// blocks all of them together can add (what that player can pay for, or a cap on
/// how many creatures may block).
#[derive(Debug, Clone, Default)]
pub(super) struct HelperGroup {
    pub(super) most: u32,
    pub(super) seats: Vec<HelperSeat>,
}

/// One legal (blocker, attacker) pair, by seat index. `gain` is how many
/// requirements exactly this pair obeys.
#[derive(Debug, Clone, Copy)]
pub(super) struct OfferedPair {
    pub(super) blocker: usize,
    pub(super) attacker: usize,
    pub(super) gain: u32,
}

/// The block declaration problem. Pairs are in the caller's preferred order.
#[derive(Debug, Clone, Default)]
pub(super) struct BlockModel {
    pub(super) blockers: Vec<BlockerSeat>,
    pub(super) attackers: Vec<AttackerSeat>,
    pub(super) helpers: Vec<HelperGroup>,
    pub(super) pairs: Vec<OfferedPair>,
    /// Requirements obeyed by any one of several offered pairs, which can be on
    /// different members of a band, as indices into `pairs`.
    pub(super) any_of: Vec<Vec<usize>>,
    /// CR 509.1b: how many distinct creatures may block.
    pub(super) blocker_cap: usize,
}

/// The best legal declaration found, as ascending indices into
/// [`BlockModel::pairs`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BlockSolution {
    pub(super) pairs: Vec<usize>,
    pub(super) score: u32,
}

/// Outcome of [`BlockModel::solve`]. `best` is `None` when nothing legal was
/// found. With `exhausted` the step budget ran out, so `best` is legal but may
/// not be the maximum.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BlockSearch {
    pub(super) best: Option<BlockSolution>,
    pub(super) exhausted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PairRule {
    Open,
    Taken,
    Barred,
}

/// One step: the declarations that keep every `Taken` pair, use no `Barred` one
/// and meet the demands below.
#[derive(Debug, Clone)]
struct Step {
    rules: Vec<PairRule>,
    /// Whether each attacker must be blocked, by enough creatures.
    engaged: Vec<bool>,
    /// Whether each blocker must block something.
    must_use: Vec<bool>,
    /// The one pair credited with each `any_of` requirement, once decided.
    credited: Vec<Option<usize>>,
    at_least: usize,
}

impl Step {
    /// Force `pair` in. False when this step already rules it out.
    fn take(&mut self, pair: usize) -> bool {
        if self.rules[pair] == PairRule::Barred {
            return false;
        }
        self.rules[pair] = PairRule::Taken;
        true
    }

    /// Rule `pair` out. False when this step already forces it in.
    fn bar(&mut self, pair: usize) -> bool {
        if self.rules[pair] == PairRule::Taken {
            return false;
        }
        self.rules[pair] = PairRule::Barred;
        true
    }
}

/// What one more block is worth, most important part first: demands of the step
/// it meets, requirements it obeys, and minus the pairs it adds.
type Gain = (i64, i64, i64);

const NOTHING: Gain = (0, 0, 0);

fn plus(left: Gain, right: Gain) -> Gain {
    (left.0 + right.0, left.1 + right.1, left.2 + right.2)
}

struct Edge {
    from: usize,
    to: usize,
    room: u32,
    gain: Gain,
}

/// A residual flow network; edge `e ^ 1` is the reverse of edge `e`.
struct Network {
    edges: Vec<Edge>,
    outgoing: Vec<Vec<usize>>,
}

impl Network {
    const SOURCE: usize = 0;
    const SINK: usize = 1;

    fn new(nodes: usize) -> Self {
        Self {
            edges: Vec::new(),
            outgoing: vec![Vec::new(); nodes],
        }
    }

    /// Add a connection and return its edge. Connections out of one node should
    /// come in falling order of gain.
    fn connect(&mut self, from: usize, to: usize, room: u32, gain: Gain) -> usize {
        let edge = self.edges.len();
        self.edges.push(Edge {
            from,
            to,
            room,
            gain,
        });
        self.edges.push(Edge {
            from: to,
            to: from,
            room: 0,
            gain: (-gain.0, -gain.1, -gain.2),
        });
        self.outgoing[from].push(edge);
        self.outgoing[to].push(edge + 1);
        edge
    }

    /// Push one unit along the most valuable open path and return its gain, or
    /// `None` when no path gains anything. Ties keep the first path found, so
    /// equal answers are stable.
    fn augment(&mut self) -> Option<Gain> {
        let mut best: Vec<Option<Gain>> = vec![None; self.outgoing.len()];
        let mut via: Vec<Option<usize>> = vec![None; self.outgoing.len()];
        let mut waiting = vec![false; self.outgoing.len()];
        let mut queue = VecDeque::from([Self::SOURCE]);
        best[Self::SOURCE] = Some(NOTHING);
        while let Some(node) = queue.pop_front() {
            waiting[node] = false;
            let Some(here) = best[node] else { continue };
            for &index in &self.outgoing[node] {
                let edge = &self.edges[index];
                if edge.room == 0 {
                    continue;
                }
                let there = plus(here, edge.gain);
                if best[edge.to].is_none_or(|known| there > known) {
                    best[edge.to] = Some(there);
                    via[edge.to] = Some(index);
                    if !std::mem::replace(&mut waiting[edge.to], true) {
                        queue.push_back(edge.to);
                    }
                }
            }
        }
        let gain = best[Self::SINK].filter(|&gain| gain > NOTHING)?;
        let mut node = Self::SINK;
        while let Some(index) = via[node] {
            self.edges[index].room -= 1;
            self.edges[index ^ 1].room += 1;
            node = self.edges[index].from;
        }
        Some(gain)
    }
}

/// A step's relaxed answer. `score` is at least that of every declaration open
/// to the step, and none of them reaches `score` with fewer pairs.
struct Relaxed {
    pairs: Vec<usize>,
    score: u32,
}

impl BlockModel {
    /// Find the declaration `legal` accepts with the highest score, and among
    /// those the fewest pairs. Remaining ties are broken the same way every time,
    /// toward earlier pairs. Examines at most `budget` steps. Blocking nothing is
    /// always judged, so running out never loses it.
    ///
    /// `legal` can turn down help the model counts on, so what this player can do
    /// alone is settled first, with a budget of its own.
    pub(super) fn solve(
        &self,
        budget: usize,
        mut legal: impl FnMut(&[usize]) -> bool,
    ) -> BlockSearch {
        let nothing = legal(&[]).then(|| BlockSolution {
            pairs: Vec::new(),
            score: 0,
        });
        if self.helpers.is_empty() {
            return self.search(budget, nothing, &mut legal);
        }
        let alone = Self {
            helpers: Vec::new(),
            ..self.clone()
        };
        let found = alone.search(budget, nothing, &mut legal).best;
        self.search(budget, found, &mut legal)
    }

    /// Improve on `best`, a legal declaration already found.
    fn search(
        &self,
        budget: usize,
        mut best: Option<BlockSolution>,
        legal: &mut impl FnMut(&[usize]) -> bool,
    ) -> BlockSearch {
        let mut open: Vec<Step> = self.first_step().into_iter().collect();
        for _ in 0..budget {
            let Some(step) = open.pop() else {
                return BlockSearch {
                    best,
                    exhausted: false,
                };
            };
            #[cfg(feature = "test-support")]
            crate::game::perf_counters::record_blocker_requirement_search_node();

            let Some(relaxed) = self.relax(&step) else {
                continue;
            };
            let Some(bound) = self.capped_bound(&step, &relaxed) else {
                continue;
            };
            let Some((most, fewest)) = self.floor_bound(&step, bound) else {
                continue;
            };
            if !improves(most, fewest, best.as_ref()) {
                continue;
            }
            let score = self.score(&relaxed.pairs);
            let accepted = legal(&relaxed.pairs);
            let split = if score < relaxed.score {
                self.split_counted_twice(&step, &relaxed.pairs)
            } else if accepted {
                Vec::new()
            } else {
                self.split_rejected(&step, &relaxed.pairs)
            };
            // The first narrower step is examined first.
            open.extend(split.into_iter().rev());
            if accepted && improves(score, relaxed.pairs.len(), best.as_ref()) {
                best = Some(BlockSolution {
                    pairs: relaxed.pairs,
                    score,
                });
            }
        }
        BlockSearch {
            best,
            exhausted: !open.is_empty(),
        }
    }

    /// CR 509.1c: how many requirements `pairs` obeys.
    fn score(&self, pairs: &[usize]) -> u32 {
        let mut blockers = HashSet::new();
        let mut attackers = HashSet::new();
        let mut score = 0;
        for &pair in pairs {
            let OfferedPair {
                blocker,
                attacker,
                gain,
            } = self.pairs[pair];
            score += gain;
            if blockers.insert(blocker) {
                score += self.blockers[blocker].any_block_gain;
            }
            if attackers.insert(attacker) {
                score += self.attackers[attacker].any_blocker_gain;
            }
        }
        let any_of = self
            .any_of
            .iter()
            .filter(|group| group.iter().any(|pair| pairs.contains(pair)))
            .count();
        score + any_of as u32
    }

    /// CR 509.1b: could `attacker` get as many blockers as it needs, if everyone who
    /// may block it did? An attacker a teammate already blocked has to.
    fn can_be_blocked(&self, attacker: usize) -> bool {
        let seat = &self.attackers[attacker];
        let own: HashSet<usize> = self
            .pairs
            .iter()
            .filter(|pair| pair.attacker == attacker)
            .map(|pair| pair.blocker)
            .collect();
        let help: u32 = self
            .helpers
            .iter()
            .map(|group| {
                let able = group
                    .seats
                    .iter()
                    .filter(|helper| helper.attackers.contains(&attacker))
                    .count();
                group.most.min(able as u32)
            })
            .sum();
        let reachable = (own.len().min(self.blocker_cap) as u32 + help).min(seat.room);
        seat.owed || (seat.floor <= reachable && seat.all_of.len() <= self.blocker_cap)
    }

    /// Every declaration. `None` when a teammate's blocks already need a pair
    /// that isn't offered.
    fn first_step(&self) -> Option<Step> {
        let mut step = Step {
            rules: vec![PairRule::Open; self.pairs.len()],
            engaged: vec![false; self.attackers.len()],
            must_use: vec![false; self.blockers.len()],
            credited: vec![None; self.any_of.len()],
            at_least: 0,
        };
        // An attacker that can't get enough blockers is never blocked, so its
        // requirements are worth nothing to anyone.
        let blockable: Vec<bool> = (0..self.attackers.len())
            .map(|attacker| self.can_be_blocked(attacker))
            .collect();
        for (index, pair) in self.pairs.iter().enumerate() {
            if !blockable[pair.attacker] {
                step.rules[index] = PairRule::Barred;
            }
        }
        self.attackers
            .iter()
            .filter(|attacker| attacker.owed)
            .flat_map(|attacker| &attacker.all_of)
            .all(|&pair| step.take(pair))
            .then_some(step)
    }

    /// Solve `step` without the restrictions the flow can't express. `None` when
    /// even that has no answer.
    fn relax(&self, step: &Step) -> Option<Relaxed> {
        const OWN: usize = 2;
        const CAPPED: usize = 3;
        let blocker_node = |blocker: usize| CAPPED + 1 + blocker;
        let own_node = |attacker: usize| blocker_node(self.blockers.len()) + attacker;
        let attacker_node = |attacker: usize| own_node(self.attackers.len()) + attacker;
        let helper_node = |helper: usize| attacker_node(self.attackers.len()) + helper;
        let helpers = self.helpers.iter().map(|group| group.seats.len());
        let group_node = |group: usize| helper_node(helpers.clone().sum()) + group;
        let mut network = Network::new(group_node(self.helpers.len()));
        let mut demanded = 0;

        let at_least = u32::try_from(step.at_least).unwrap_or(u32::MAX);
        demanded += i64::from(at_least);
        network.connect(Network::SOURCE, OWN, at_least, (1, 0, 0));
        network.connect(Network::SOURCE, OWN, u32::MAX, NOTHING);

        // CR 509.1b: a blocker's first attacker uses one place under the cap on
        // distinct blockers. Its further attackers don't, so they go around it.
        let cap = u32::try_from(self.blocker_cap).unwrap_or(u32::MAX);
        network.connect(OWN, CAPPED, cap, NOTHING);
        for (index, blocker) in self.blockers.iter().enumerate() {
            let node = blocker_node(index);
            let must_use = i64::from(step.must_use[index]);
            demanded += must_use;
            let first = (must_use, i64::from(blocker.any_block_gain), 0);
            network.connect(CAPPED, node, blocker.capacity.min(1), first);
            network.connect(OWN, node, blocker.capacity.saturating_sub(1), NOTHING);
        }

        let any_of_gain = self.any_of_gain(step);
        let mut pair_edges = Vec::with_capacity(self.pairs.len());
        for (index, pair) in self.pairs.iter().enumerate() {
            let taken = match step.rules[index] {
                PairRule::Barred => continue,
                PairRule::Taken => 1,
                PairRule::Open => 0,
            };
            demanded += taken;
            let edge = network.connect(
                blocker_node(pair.blocker),
                own_node(pair.attacker),
                1,
                (taken, i64::from(pair.gain + any_of_gain[index]), -1),
            );
            pair_edges.push((index, edge));
        }

        for (index, attacker) in self.attackers.iter().enumerate() {
            let engaged = i64::from(step.engaged[index]);
            demanded += engaged;
            let first = (engaged, i64::from(attacker.any_blocker_gain), 0);
            network.connect(own_node(index), attacker_node(index), 1, first);
            network.connect(own_node(index), attacker_node(index), u32::MAX, NOTHING);

            let floor = if step.engaged[index] || attacker.owed {
                attacker.floor
            } else {
                0
            };
            demanded += i64::from(floor);
            let spare = attacker.room.checked_sub(floor)?;
            network.connect(attacker_node(index), Network::SINK, floor, (1, 0, 0));
            network.connect(attacker_node(index), Network::SINK, spare, NOTHING);
        }
        let mut next_helper = 0;
        for (index, group) in self.helpers.iter().enumerate() {
            network.connect(Network::SOURCE, group_node(index), group.most, NOTHING);
            for helper in &group.seats {
                let node = helper_node(next_helper);
                next_helper += 1;
                network.connect(group_node(index), node, helper.capacity, NOTHING);
                for &attacker in &helper.attackers {
                    network.connect(node, attacker_node(attacker), 1, NOTHING);
                }
            }
        }

        // Every unit gains no more than the one before it, so the first one that
        // gains nothing ends the search at the optimum.
        let mut total = NOTHING;
        while let Some(gain) = network.augment() {
            total = plus(total, gain);
        }
        if total.0 < demanded {
            return None;
        }
        Some(Relaxed {
            pairs: pair_edges
                .into_iter()
                .filter(|&(_, edge)| network.edges[edge].room == 0)
                .map(|(index, _)| index)
                .collect(),
            score: u32::try_from(total.1).unwrap_or(0),
        })
    }

    /// How many requirements each offered pair may obey through `any_of`.
    fn any_of_gain(&self, step: &Step) -> Vec<u32> {
        let mut gain = vec![0; self.pairs.len()];
        for (group, credited) in self.any_of.iter().zip(&step.credited) {
            match credited {
                Some(pair) => gain[*pair] += 1,
                None => group.iter().for_each(|&pair| gain[pair] += 1),
            }
        }
        gain
    }

    /// The creatures `step` already commits to block something.
    fn committed_blockers(&self, step: &Step) -> HashSet<usize> {
        let taken = self
            .pairs
            .iter()
            .zip(&step.rules)
            .filter(|&(_, &rule)| rule == PairRule::Taken)
            .map(|(pair, _)| pair.blocker);
        (0..self.blockers.len())
            .filter(|&blocker| step.must_use[blocker])
            .chain(taken)
            .collect()
    }

    /// For each blocker, the most requirements its own blocks could obey in `step`.
    fn blocker_values(&self, step: &Step) -> Vec<u32> {
        let any_of = self.any_of_gain(step);
        let mut offers = vec![Vec::new(); self.blockers.len()];
        for (index, pair) in self.pairs.iter().enumerate() {
            if step.rules[index] != PairRule::Barred {
                let value =
                    pair.gain + any_of[index] + self.attackers[pair.attacker].any_blocker_gain;
                offers[pair.blocker].push(value);
            }
        }
        offers
            .into_iter()
            .zip(&self.blockers)
            .map(|(mut values, blocker)| {
                if values.is_empty() {
                    return 0;
                }
                values.sort_unstable_by(|left, right| right.cmp(left));
                let blocks: u32 = values.iter().take(blocker.capacity as usize).sum();
                blocks + blocker.any_block_gain
            })
            .collect()
    }

    /// CR 509.1b: tighten `relaxed` by the cap on distinct blockers, which the flow
    /// applies only in part to creatures that can block several attackers. No
    /// declaration of `step` obeys more requirements than the first number, and none
    /// that obeys that many uses fewer pairs than the second. `None` when the step
    /// already commits too many blockers.
    fn capped_bound(&self, step: &Step, relaxed: &Relaxed) -> Option<(u32, usize)> {
        if self.blocker_cap >= self.blockers.len() {
            return Some((relaxed.score, relaxed.pairs.len()));
        }
        let committed = self.committed_blockers(step);
        let places = self.blocker_cap.checked_sub(committed.len())?;
        let (certain, mut others): (Vec<_>, Vec<_>) = self
            .blocker_values(step)
            .into_iter()
            .enumerate()
            .partition(|(blocker, _)| committed.contains(blocker));
        others.sort_unstable_by_key(|&(_, value)| std::cmp::Reverse(value));
        let most = certain
            .iter()
            .chain(others.iter().take(places))
            .map(|&(_, value)| value)
            .sum::<u32>()
            .min(relaxed.score);
        if most == relaxed.score {
            return Some((most, relaxed.pairs.len()));
        }

        // Even the most valuable pairs, by the most valuable blockers, need this
        // many to reach `most`.
        let any_of = self.any_of_gain(step);
        let mut pair_values: Vec<u32> = self
            .pairs
            .iter()
            .enumerate()
            .filter(|&(index, _)| step.rules[index] != PairRule::Barred)
            .map(|(index, pair)| {
                pair.gain + any_of[index] + self.attackers[pair.attacker].any_blocker_gain
            })
            .collect();
        pair_values.sort_unstable_by(|left, right| right.cmp(left));
        let mut first_gains: Vec<u32> = self
            .blockers
            .iter()
            .map(|blocker| blocker.any_block_gain)
            .collect();
        first_gains.sort_unstable_by(|left, right| right.cmp(left));
        first_gains.truncate(self.blocker_cap);
        let mut reached = 0;
        let fewest = pair_values
            .iter()
            .enumerate()
            .take_while(|&(index, value)| {
                let short = reached < most;
                reached += value + first_gains.get(index).copied().unwrap_or(0);
                short
            })
            .count();
        Some((most, fewest))
    }

    /// CR 509.1b + CR 702.111b: tighten `bound` by the creatures that blocker floors
    /// use up, which the flow doesn't count: under menace two Bears block one
    /// attacker, not two. Blocks are split between creatures that may block as many
    /// attackers as they are offered, which this ignores, and the rest, which share
    /// their capacities among the attackers. The best share is a knapsack over the
    /// attackers. `None` when no declaration of `step` blocks every attacker it
    /// must.
    fn floor_bound(&self, step: &Step, bound: (u32, usize)) -> Option<(u32, usize)> {
        if self.attackers.iter().all(|attacker| attacker.floor <= 1) {
            return Some(bound);
        }
        let any_of = self.any_of_gain(step);
        let mut offers = vec![Vec::new(); self.blockers.len()];
        for (index, pair) in self.pairs.iter().enumerate() {
            if step.rules[index] != PairRule::Barred {
                offers[pair.blocker].push((pair.attacker, pair.gain + any_of[index]));
            }
        }
        let mut scarce = vec![Vec::new(); self.attackers.len()];
        let mut plenty = vec![Vec::new(); self.attackers.len()];
        let (mut capacities, mut first_gains) = (Vec::new(), Vec::new());
        let mut certain = 0;
        for (offered, blocker) in offers.iter().zip(&self.blockers) {
            if offered.is_empty() {
                continue;
            }
            let unlimited = blocker.capacity as usize >= offered.len();
            if unlimited {
                certain += blocker.any_block_gain;
            } else {
                capacities.push(blocker.capacity as usize);
                first_gains.push(blocker.any_block_gain);
            }
            for &(attacker, gain) in offered {
                let side = if unlimited { &mut plenty } else { &mut scarce };
                side[attacker].push(gain);
            }
        }
        // CR 509.1b: only `blocker_cap` creatures may block, so only the largest
        // capacities and first-block gains among them count.
        capacities.sort_unstable_by(|left, right| right.cmp(left));
        capacities.truncate(self.blocker_cap);
        first_gains.sort_unstable_by(|left, right| right.cmp(left));
        first_gains.truncate(self.blocker_cap);
        let shared: usize = capacities.iter().sum();

        // `best[uses]`: the most requirements, then the fewest pairs, for the
        // attackers so far with at most `uses` blocks by the shared creatures.
        let mut best: Vec<Option<(u32, usize)>> = vec![Some((0, 0)); shared + 1];
        for (index, attacker) in self.attackers.iter().enumerate() {
            let mut few = std::mem::take(&mut scarce[index]);
            let mut many = std::mem::take(&mut plenty[index]);
            few.sort_unstable_by(|left, right| right.cmp(left));
            many.sort_unstable_by(|left, right| right.cmp(left));
            let help: u32 = self
                .helpers
                .iter()
                .map(|group| {
                    let able = group
                        .seats
                        .iter()
                        .filter(|helper| helper.attackers.contains(&index))
                        .count();
                    group.most.min(able as u32)
                })
                .sum();
            let floor = attacker.floor.saturating_sub(help) as usize;
            let room = attacker.room as usize;
            let worth = many.iter().filter(|&&gain| gain > 0).count();
            // Blocked with `uses` shared creatures: what it is worth and how many
            // pairs that takes.
            let blocked: Vec<(usize, u32, usize)> = (0..=few.len().min(shared).min(room))
                .filter_map(|uses| {
                    let needed = floor.saturating_sub(uses).max(1 - uses.min(1));
                    if needed > many.len() || needed + uses > room {
                        return None;
                    }
                    let others = needed.max(worth).min(room - uses).min(many.len());
                    let score = attacker.any_blocker_gain
                        + few[..uses].iter().sum::<u32>()
                        + many[..others].iter().sum::<u32>();
                    Some((uses, score, uses + others))
                })
                .collect();
            best = (0..=shared)
                .map(|uses| {
                    let left_alone = (!step.engaged[index]).then_some(best[uses]).flatten();
                    blocked
                        .iter()
                        .filter(|&&(taken, ..)| taken <= uses)
                        .filter_map(|&(taken, score, pairs)| {
                            best[uses - taken]
                                .map(|(before, length)| (before + score, length + pairs))
                        })
                        .chain(left_alone)
                        .fold(None, |most, option| Some(better(most, option)))
                })
                .collect();
        }
        let mut first = certain;
        let mut found = None;
        for (uses, reached) in best.into_iter().enumerate() {
            if uses > 0 {
                first += first_gains.get(uses - 1).copied().unwrap_or(0);
            }
            if let Some((score, pairs)) = reached {
                found = Some(better(found, (score + first, pairs)));
            }
        }
        let (score, pairs) = found?;
        Some(match score.cmp(&bound.0) {
            std::cmp::Ordering::Less => (score, pairs),
            std::cmp::Ordering::Greater => bound,
            std::cmp::Ordering::Equal => (score, pairs.max(bound.1)),
        })
    }

    /// The relaxed answer counted an `any_of` requirement once per member pair.
    /// Credit one member alone, or do without that member.
    fn split_counted_twice(&self, step: &Step, used: &[usize]) -> Vec<Step> {
        let Some((group, members)) = self
            .any_of
            .iter()
            .enumerate()
            .filter(|&(group, _)| step.credited[group].is_none())
            .map(|(group, pairs)| {
                let members: Vec<usize> = pairs
                    .iter()
                    .copied()
                    .filter(|pair| used.contains(pair))
                    .collect();
                (group, members)
            })
            .find(|(_, members)| members.len() > 1)
        else {
            return Vec::new();
        };
        let member = members
            .iter()
            .copied()
            .find(|&pair| step.rules[pair] == PairRule::Taken)
            .unwrap_or(members[0]);
        let mut with = step.clone();
        with.credited[group] = Some(member);
        let mut without = step.clone();
        let mut steps = Vec::new();
        if with.take(member) {
            steps.push(with);
        }
        if without.bar(member) {
            steps.push(without);
        }
        steps
    }

    /// Split a step whose relaxed answer is illegal. The narrower steps cover
    /// every declaration of `step` except `used` itself.
    fn split_rejected(&self, step: &Step, used: &[usize]) -> Vec<Step> {
        let distinct: HashSet<usize> = used.iter().map(|&pair| self.pairs[pair].blocker).collect();
        if distinct.len() > self.blocker_cap {
            // The flow let these block past the cap. Settle the one worth the most,
            // so a good declaration turns up before the rest are ruled out.
            let values = self.blocker_values(step);
            #[expect(clippy::disallowed_methods, reason = "block requirement search order")]
            let uncounted = distinct
                .iter()
                .copied()
                .filter(|&blocker| self.blockers[blocker].capacity > 1 && !step.must_use[blocker])
                .max_by_key(|&blocker| (values[blocker], std::cmp::Reverse(blocker)));
            if let Some(blocker) = uncounted {
                let mut counted = step.clone();
                counted.must_use[blocker] = true;
                let committed = self.committed_blockers(&counted);
                let counted = if committed.len() < self.blocker_cap {
                    Some(counted)
                } else {
                    self.bar_all(&counted, |pair| !committed.contains(&pair.blocker))
                };
                let idle = self.bar_all(step, |pair| pair.blocker == blocker);
                return counted.into_iter().chain(idle).collect();
            }
        }

        // CR 702.111b: of the attackers left short of their floor, settle the one
        // worth the most first, so a good declaration turns up early.
        let counts: Vec<u32> = (0..self.attackers.len())
            .map(|index| {
                used.iter()
                    .filter(|&&pair| self.pairs[pair].attacker == index)
                    .count() as u32
            })
            .collect();
        #[expect(clippy::disallowed_methods, reason = "block requirement search order")]
        let short = (0..self.attackers.len())
            .filter(|&index| {
                let attacker = &self.attackers[index];
                counts[index] > 0
                    && counts[index] < attacker.floor
                    && !step.engaged[index]
                    && attacker.all_of.iter().all(|pair| used.contains(pair))
            })
            .max_by_key(|&index| (self.floor_worth(index), std::cmp::Reverse(index)));
        if let Some(index) = short {
            let mut blocked = step.clone();
            blocked.engaged[index] = true;
            return std::iter::once(blocked)
                .chain(self.unblocked(step, index))
                .collect();
        }

        for (index, attacker) in self.attackers.iter().enumerate() {
            let count = counts[index];
            if count == 0 {
                continue;
            }
            let mut blocked = step.clone();
            if attacker.all_of.iter().any(|pair| !used.contains(pair)) {
                // CR 509.1b (Tromokratis): blocked by all of them, or not at all.
                if !attacker.all_of.iter().all(|&pair| blocked.take(pair)) {
                    return self.unblocked(step, index).into_iter().collect();
                }
            } else if count < attacker.floor && !step.engaged[index] {
                // CR 702.111b: blocked by enough creatures, or not at all.
                blocked.engaged[index] = true;
            } else {
                continue;
            }
            return std::iter::once(blocked)
                .chain(self.unblocked(step, index))
                .collect();
        }

        // A restriction the model doesn't know ("can't block alone", or something
        // a teammate can't complete). Any other declaration either lacks one of
        // these pairs or adds to all of them.
        let mut steps = Vec::new();
        let mut kept = step.clone();
        for &pair in used {
            let mut without = kept.clone();
            if without.bar(pair) {
                steps.push(without);
            }
            kept.take(pair);
        }
        kept.at_least = used.len() + 1;
        steps.push(kept);
        steps
    }

    /// The most requirements `attacker` is worth when it gets exactly its floor.
    fn floor_worth(&self, attacker: usize) -> u32 {
        let mut gains: Vec<u32> = self
            .pairs
            .iter()
            .filter(|pair| pair.attacker == attacker)
            .map(|pair| pair.gain)
            .collect();
        gains.sort_unstable_by(|left, right| right.cmp(left));
        let seat = &self.attackers[attacker];
        seat.any_blocker_gain + gains.iter().take(seat.floor as usize).sum::<u32>()
    }

    /// `step` without any block on `attacker`, unless it already forces one.
    fn unblocked(&self, step: &Step, attacker: usize) -> Option<Step> {
        if step.engaged[attacker] {
            return None;
        }
        self.bar_all(step, |pair| pair.attacker == attacker)
    }

    /// `step` without any pair `barred` selects, unless it already forces one in.
    fn bar_all(&self, step: &Step, barred: impl Fn(&OfferedPair) -> bool) -> Option<Step> {
        let mut without = step.clone();
        self.pairs
            .iter()
            .enumerate()
            .filter(|(_, pair)| barred(pair))
            .all(|(index, _)| without.bar(index))
            .then_some(without)
    }
}

/// The better of two (score, length) results: more requirements, then fewer pairs.
fn better(left: Option<(u32, usize)>, right: (u32, usize)) -> (u32, usize) {
    match left {
        Some(left)
            if (left.0, std::cmp::Reverse(left.1)) >= (right.0, std::cmp::Reverse(right.1)) =>
        {
            left
        }
        _ => right,
    }
}

/// Is a declaration with this score and length better than `best`?
fn improves(score: u32, length: usize, best: Option<&BlockSolution>) -> bool {
    best.is_none_or(|best| score > best.score || (score == best.score && length < best.pairs.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{Rng, SeedableRng};
    use rand_chacha::ChaCha8Rng;

    /// Can the helpers bring every blocked or owed attacker to its floor together?
    fn helpers_can_finish(model: &BlockModel, by_attacker: &[u32]) -> bool {
        fn assign(
            model: &BlockModel,
            helper: usize,
            most: &mut [u32],
            missing: &mut [u32],
        ) -> bool {
            if missing.iter().all(|&count| count == 0) {
                return true;
            }
            let mut seats = model
                .helpers
                .iter()
                .enumerate()
                .flat_map(|(group, helpers)| helpers.seats.iter().map(move |seat| (group, seat)));
            let Some((group, seat)) = seats.nth(helper) else {
                return false;
            };
            (0u32..1 << seat.attackers.len()).any(|mask| {
                if mask.count_ones() > seat.capacity.min(most[group]) {
                    return false;
                }
                let mut most = most.to_vec();
                most[group] -= mask.count_ones();
                let mut left = missing.to_vec();
                for (position, &attacker) in seat.attackers.iter().enumerate() {
                    if mask & (1 << position) != 0 {
                        left[attacker] = left[attacker].saturating_sub(1);
                    }
                }
                assign(model, helper + 1, &mut most, &mut left)
            })
        }
        let mut missing: Vec<u32> = by_attacker
            .iter()
            .zip(&model.attackers)
            .map(|(&count, attacker)| {
                if count > 0 || attacker.owed {
                    attacker.floor.saturating_sub(count)
                } else {
                    0
                }
            })
            .collect();
        let mut most: Vec<u32> = model.helpers.iter().map(|group| group.most).collect();
        assign(model, 0, &mut most, &mut missing)
    }

    /// Every restriction, judged the way `validate_blockers_core` judges them.
    fn obeys_restrictions(model: &BlockModel, companion: Option<usize>, pairs: &[usize]) -> bool {
        let mut by_blocker = vec![0u32; model.blockers.len()];
        let mut by_attacker = vec![0u32; model.attackers.len()];
        for &pair in pairs {
            by_blocker[model.pairs[pair].blocker] += 1;
            by_attacker[model.pairs[pair].attacker] += 1;
        }
        let blocking: Vec<usize> = (0..by_blocker.len())
            .filter(|&blocker| by_blocker[blocker] > 0)
            .collect();
        blocking.len() <= model.blocker_cap
            && by_blocker
                .iter()
                .zip(&model.blockers)
                .all(|(&count, blocker)| count <= blocker.capacity)
            && by_attacker
                .iter()
                .zip(&model.attackers)
                .all(|(&count, attacker)| {
                    count.max(if count > 0 || attacker.owed {
                        attacker.floor
                    } else {
                        0
                    }) <= attacker.room
                        && ((count == 0 && !attacker.owed)
                            || attacker.all_of.iter().all(|pair| pairs.contains(pair)))
                })
            && helpers_can_finish(model, &by_attacker)
            && companion.is_none_or(|lonely| blocking != [lonely])
    }

    fn brute_force(model: &BlockModel, companion: Option<usize>) -> Option<(u32, usize)> {
        (0u32..1 << model.pairs.len())
            .map(|mask| {
                (0..model.pairs.len())
                    .filter(|pair| mask & (1 << pair) != 0)
                    .collect::<Vec<_>>()
            })
            .filter(|pairs| obeys_restrictions(model, companion, pairs))
            .map(|pairs| (model.score(&pairs), pairs.len()))
            .max_by_key(|&(score, length)| (score, std::cmp::Reverse(length)))
    }

    fn random_model(rng: &mut ChaCha8Rng) -> (BlockModel, Option<usize>) {
        let blockers: Vec<BlockerSeat> = (0..rng.random_range(1..=4))
            .map(|_| BlockerSeat {
                capacity: [1, 1, 2, u32::MAX][rng.random_range(0..4)],
                any_block_gain: rng.random_range(0..=1),
            })
            .collect();
        let mut attackers: Vec<AttackerSeat> = (0..rng.random_range(1..=4))
            .map(|_| {
                let floor = rng.random_range(0..=3);
                AttackerSeat {
                    room: [1, 2, u32::MAX][rng.random_range(0..3)],
                    floor,
                    all_of: Vec::new(),
                    owed: rng.random_range(0..6) == 0,
                    any_blocker_gain: rng.random_range(0..=1),
                }
            })
            .collect();
        let mut pairs = Vec::new();
        for blocker in 0..blockers.len() {
            for attacker in 0..attackers.len() {
                if pairs.len() < 10 && rng.random_range(0..4) > 0 {
                    pairs.push(OfferedPair {
                        blocker,
                        attacker,
                        gain: rng.random_range(0..6) / 4,
                    });
                }
            }
        }
        if rng.random_range(0..3) == 0 {
            let together = rng.random_range(0..attackers.len());
            attackers[together].all_of = (0..pairs.len())
                .filter(|&pair| pairs[pair].attacker == together)
                .collect();
        }
        let helpers = (0..[0, 0, 1, 2][rng.random_range(0..4)])
            .map(|_| HelperGroup {
                most: [1, 2, u32::MAX][rng.random_range(0..3)],
                seats: (0..rng.random_range(1..=2))
                    .map(|_| HelperSeat {
                        capacity: [1, 1, u32::MAX][rng.random_range(0..3)],
                        attackers: (0..attackers.len())
                            .filter(|_| rng.random_range(0..3) > 0)
                            .collect(),
                    })
                    .collect(),
            })
            .collect();
        let any_of = (0..rng.random_range(0..=2))
            .map(|_| {
                let attacker = rng.random_range(0..attackers.len());
                (0..pairs.len())
                    .filter(|&pair| pairs[pair].attacker == attacker && rng.random_range(0..3) > 0)
                    .collect()
            })
            .collect();
        let companion = (rng.random_range(0..3) == 0).then(|| rng.random_range(0..blockers.len()));
        let blocker_cap = [1, 2, usize::MAX, usize::MAX][rng.random_range(0..4)];
        (
            BlockModel {
                blockers,
                attackers,
                helpers,
                pairs,
                any_of,
                blocker_cap,
            },
            companion,
        )
    }

    /// CR 509.1b + CR 509.1c: on small boards the solver and an exhaustive search
    /// agree on the maximum and on the fewest pairs that reach it.
    #[test]
    fn agrees_with_exhaustive_search() {
        let mut rng = ChaCha8Rng::seed_from_u64(509);
        let mut constrained = 0;
        for case in 0..1500 {
            let (model, companion) = random_model(&mut rng);
            let search = model.solve(usize::MAX, |pairs| {
                obeys_restrictions(&model, companion, pairs)
            });
            assert!(!search.exhausted);
            let expected = brute_force(&model, companion);
            let found = search.best.as_ref().map(|best| {
                assert!(
                    obeys_restrictions(&model, companion, &best.pairs),
                    "case {case}"
                );
                assert_eq!(best.score, model.score(&best.pairs), "case {case}");
                (best.score, best.pairs.len())
            });
            assert_eq!(found, expected, "case {case}: {model:?} {companion:?}");
            let everything: u32 = model.score(&(0..model.pairs.len()).collect::<Vec<_>>());
            constrained += usize::from(expected.is_some_and(|(score, _)| score < everything));
        }
        assert!(
            constrained > 200,
            "restrictions must cost requirements in many cases, got {constrained}"
        );
    }

    fn wide(attackers: usize, seat: AttackerSeat, gain: u32) -> BlockModel {
        BlockModel {
            blockers: vec![BlockerSeat {
                capacity: u32::MAX,
                any_block_gain: 0,
            }],
            attackers: vec![seat; attackers],
            pairs: (0..attackers)
                .map(|attacker| OfferedPair {
                    blocker: 0,
                    attacker,
                    gain,
                })
                .collect(),
            blocker_cap: usize::MAX,
            ..Default::default()
        }
    }

    /// An any-number blocker against 200 attackers it must block takes one step.
    #[test]
    fn any_number_blocker_takes_every_required_attacker_at_once() {
        let open = AttackerSeat {
            room: u32::MAX,
            ..Default::default()
        };
        let model = wide(200, open, 1);
        let search = model.solve(1, |_| true);
        assert!(!search.exhausted);
        assert_eq!(search.best.expect("a declaration").score, 200);
    }

    /// CR 702.111b: alone against 200 menace attackers it can block none.
    #[test]
    fn unreachable_floors_are_ruled_out_at_once() {
        let menace = AttackerSeat {
            room: u32::MAX,
            floor: 2,
            ..Default::default()
        };
        let model = wide(200, menace, 1);
        let search = model.solve(1, |pairs| pairs.is_empty());
        assert!(!search.exhausted);
        assert_eq!(
            search.best,
            Some(BlockSolution {
                pairs: Vec::new(),
                score: 0
            })
        );
    }

    /// Running out of steps reports it and keeps the best legal declaration found.
    #[test]
    fn exhausted_search_reports_it() {
        let open = AttackerSeat {
            room: u32::MAX,
            ..Default::default()
        };
        let search = wide(8, open, 1).solve(3, |pairs| pairs.is_empty());
        assert!(search.exhausted);
        assert_eq!(
            search.best,
            Some(BlockSolution {
                pairs: Vec::new(),
                score: 0
            })
        );
    }

    /// CR 805.10d: one helper can complete only one of eight lone menace blocks,
    /// so the step count follows the few attackers that can be blocked at all.
    #[test]
    fn a_teammates_single_creature_completes_one_floor() {
        let menace = AttackerSeat {
            room: u32::MAX,
            floor: 2,
            ..Default::default()
        };
        let mut model = wide(8, menace, 1);
        model.blockers.push(BlockerSeat {
            capacity: 1,
            any_block_gain: 0,
        });
        model.pairs.extend((0..8).map(|attacker| OfferedPair {
            blocker: 1,
            attacker,
            gain: 1,
        }));
        model.helpers = vec![HelperGroup {
            most: 1,
            seats: vec![
                HelperSeat {
                    capacity: 1,
                    attackers: (0..8).collect(),
                };
                3
            ],
        }];
        let search = model.solve(1024, |pairs| obeys_restrictions(&model, None, pairs));
        assert!(!search.exhausted);
        assert_eq!(search.best.expect("a declaration").score, 3);
    }

    /// What this player can do alone is found even when every step that counts on a
    /// teammate is turned down and the budget runs out.
    #[test]
    fn refused_help_does_not_hide_what_one_player_can_do() {
        let menace = AttackerSeat {
            room: u32::MAX,
            floor: 2,
            ..Default::default()
        };
        let mut model = wide(8, menace, 1);
        model.blockers.push(BlockerSeat {
            capacity: 1,
            any_block_gain: 0,
        });
        model.pairs.extend((0..8).map(|attacker| OfferedPair {
            blocker: 1,
            attacker,
            gain: 1,
        }));
        let alone = model.clone();
        model.helpers = vec![HelperGroup {
            most: u32::MAX,
            seats: vec![
                HelperSeat {
                    capacity: 1,
                    attackers: (0..8).collect(),
                };
                3
            ],
        }];
        let search = model.solve(1024, |pairs| obeys_restrictions(&alone, None, pairs));
        assert_eq!(search.best.expect("a declaration").score, 2);
    }

    /// CR 509.1b: with room for two blockers nothing can block an attacker that needs
    /// three, so forty creatures that must block it are no better than others, and
    /// the two creatures that twice must block the other attacker are the answer.
    #[test]
    fn requirements_to_block_the_unblockable_are_worth_nothing() {
        let mut pairs: Vec<OfferedPair> = (0..40)
            .flat_map(|blocker| {
                (0..2).map(move |attacker| OfferedPair {
                    blocker,
                    attacker,
                    gain: 1,
                })
            })
            .collect();
        pairs.extend((40..42).map(|blocker| OfferedPair {
            blocker,
            attacker: 0,
            gain: 2,
        }));
        let open = AttackerSeat {
            room: u32::MAX,
            ..Default::default()
        };
        let model = BlockModel {
            blockers: vec![
                BlockerSeat {
                    capacity: 2,
                    any_block_gain: 0,
                };
                42
            ],
            attackers: vec![open.clone(), AttackerSeat { floor: 3, ..open }],
            pairs,
            blocker_cap: 2,
            ..Default::default()
        };
        let search = model.solve(16, |pairs| obeys_restrictions(&model, None, pairs));
        assert!(!search.exhausted);
        assert_eq!(
            search.best,
            Some(BlockSolution {
                pairs: vec![80, 81],
                score: 4
            })
        );
    }

    /// CR 509.1b: under a cap on distinct blockers, sixty creatures that can each
    /// block both attackers cost no more steps than a few, and the two worth the
    /// most are found.
    #[test]
    fn capped_wide_blockers_are_not_tried_one_by_one() {
        let blockers: Vec<BlockerSeat> = (0..62)
            .map(|index| BlockerSeat {
                capacity: 2,
                any_block_gain: u32::from(index >= 60),
            })
            .collect();
        let pairs = (0..62)
            .flat_map(|blocker| {
                (0..2).map(move |attacker| OfferedPair {
                    blocker,
                    attacker,
                    gain: 1,
                })
            })
            .collect();
        let model = BlockModel {
            blockers,
            attackers: vec![
                AttackerSeat {
                    room: u32::MAX,
                    ..Default::default()
                };
                2
            ],
            pairs,
            blocker_cap: 2,
            ..Default::default()
        };
        let search = model.solve(16, |pairs| obeys_restrictions(&model, None, pairs));
        assert!(!search.exhausted);
        assert_eq!(
            search.best,
            Some(BlockSolution {
                pairs: vec![120, 121, 122, 123],
                score: 6
            })
        );
    }
}
