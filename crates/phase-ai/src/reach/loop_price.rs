//! CR 733.2a: how many repetitions of its own mana loop a proposer declares, found by playing its
//! cards out on copies of the game.
//!
//! A win comes first: a line [`super::find_lethal_line`] certifies, or a "you win" trigger whose
//! life condition holds. With no win in reach, every play that still changes something is made
//! once, with the loop's mana renewed for each. The first frame, the game after some number of
//! repetitions, whose own mana pays for the line of these plays decides the count, at a life total
//! that earns an extra turn or a transformation. A play that a line leaves out starts a line of its
//! own, and the line that needs the most repetitions counts.

use std::cell::Cell;
use std::collections::{HashSet, VecDeque};
use std::iter::{zip, Peekable};
use std::rc::Rc;

use engine::ai_support::{
    as_if_sized_like, candidate_actions, effect_reads_players, flat_priority_actions,
    mana_offer_frames, play_changes_something, reaches_others, reads_life, same_but_for_objects,
    same_objects, trigger_reads_players,
};
use engine::game::casting::{can_activate_ability_now, can_pay_cost_after_auto_tap};
use engine::game::engine::apply_as_current_for_simulation;
use engine::game::game_object::GameObject;
use engine::game::layers::{flush_layers, mark_layers_full};
use engine::game::mana_abilities::{can_activate_mana_ability_now_gated, ManaActivationGates};
use engine::game::mana_sources::auto_tap_never_activates;
use engine::game::players::{is_alive, is_opponent, next_player_in_turn_order};
use engine::game::quantity::resolve_quantity;
use engine::game::stack::settle_play;
use engine::game::static_abilities::player_has_cant_win;
use engine::game::targeting::find_legal_targets;
use engine::types::ability::{
    is_mana_ability, AbilityCondition, AbilityCost, AbilityDefinition, AbilityKind,
    ActivationRestriction, Effect, QuantityExpr, QuantityRef, TargetFilter, TargetRef,
    TriggerCondition, TriggerConstraint, TriggerDefinition,
};
use engine::types::actions::GameAction;
use engine::types::card_type::{CoreType, Supertype};
use engine::types::game_state::{
    DistributionUnit, GameState, LoopDetectionMode, TargetSelectionProgress, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

use super::sources::x_shard_count;

/// The most repetitions performed. The largest generic mana cost printed on a tournament-legal
/// card is {20} (Spawnsire of Ulamog, Avatar Kuruk).
const MOST_WALKED: usize = 64;

/// The greatest X tried for an exact match, such as with a mana value.
const MOST_MATCHED: u32 = 20;

/// The work one offer may cost. An action on a copy of a small game costs about twenty.
const MOST_WORK: u32 = 76_000;

/// How many frames before the last one walked are kept.
const KEPT: usize = 8;

/// The most actions one play may take, its prompts and passes included.
const MOST_ACTIONS: usize = 64;

/// Where the numbers of what a play makes start, past any the loop itself gives, so that it is the
/// same object at every frame.
const FIRST_MADE: u64 = 1 << 32;

/// An offer has something that can't be tried in full; [`priced_count`] says what it gets.
struct NotInFull;

/// What is left of the work one offer may cost; `None` once something cost more than was left.
struct Work(Cell<Option<u32>>);

impl Work {
    fn new() -> Self {
        Work(Cell::new(Some(MOST_WORK)))
    }

    fn is_out(&self) -> bool {
        self.0.get().is_none()
    }

    fn spend(&self, cost: usize) {
        let left = self.0.get();
        self.0
            .set(left.and_then(|left| left.checked_sub(cost as u32)));
    }

    /// Makes `action` in `state`. Each object it moves costs more: a player who leaves the game
    /// takes a hundred along.
    fn act(&self, state: &mut GameState, action: GameAction) -> Result<(), Stop> {
        let mana: usize = (state.players.iter().map(|seat| seat.mana_pool.total())).sum();
        self.spend(16 + state.objects.len() / 50 + state.battlefield.len() / 4 + mana / 50);
        if self.is_out() {
            return Err(Stop::Unknown);
        }
        let moved = state.zone_changes_this_turn.len();
        apply_as_current_for_simulation(state, action).map_err(|_| Stop::Refused)?;
        self.spend(8 * state.zone_changes_this_turn.len().saturating_sub(moved));
        Ok(())
    }

    /// Takes what a listing of `state`'s plays or a comparison with it costs.
    fn look_over(&self, state: &GameState) {
        self.spend(state.objects.len() / 4 + state.battlefield.len() / 4);
    }
}

/// The count at which `player` declares its offer of `most` repetitions, or `None` when it has no
/// use for one.
pub(crate) fn priced_count(offer: &GameState, player: PlayerId, most: u32) -> Option<u32> {
    let work = Work::new();
    let mut goals = Goals::default();
    let table = Table::of(offer, player, most as usize, &work, &mut goals);
    let count = match table.and_then(|table| table.count()) {
        Ok(count) if !work.is_out() => count,
        // The one place that says what an offer not tried in full gets. The goals of a walk that
        // ended early say nothing of the counts it didn't come to.
        _ if goals.0.len() <= most as usize => most as usize,
        _ => (goals.greatest_count(!player_has_cant_win(offer, player))).unwrap_or(most as usize),
    };
    (count > 0).then_some(count as u32)
}

/// The life goals of the proposer after each number of repetitions.
#[derive(Default)]
struct Goals(Vec<Vec<LifeGoal>>);

impl Goals {
    /// Whether every goal that some count reaches holds after `n` repetitions.
    fn all_hold(&self, n: usize, can_win: bool) -> bool {
        let is_reached =
            |i: usize| (self.0.iter()).any(|at| at.get(i).is_some_and(|goal| goal.is_met(can_win)));
        (self.0[n].iter().enumerate()).all(|(i, goal)| goal.holds || !is_reached(i))
    }

    /// The greatest count at which they all hold, when some count reaches one.
    fn greatest_count(&self, can_win: bool) -> Option<usize> {
        let has_goal = self.0.iter().flatten().any(|goal| goal.is_met(can_win));
        let mut counts = (0..self.0.len()).rev();
        counts.find(|&n| has_goal && self.all_hold(n, can_win))
    }
}

/// `offer` after none and each of `walked` repetitions, performed as they are asked for, each a
/// start for plays.
fn frames<'a>(
    offer: &'a GameState,
    walked: usize,
    work: &'a Work,
) -> impl Iterator<Item = GameState> + 'a {
    (mana_offer_frames(offer).into_iter().flatten())
        .take(walked + 1)
        .map(|mut frame| {
            work.spend(50 + frame.battlefield.len() / 4);
            work.look_over(&frame);
            frame.loop_detection = LoopDetectionMode::Off;
            frame.next_object_id = FIRST_MADE;
            frame
        })
        .take_while(|_| !work.is_out())
}

/// `state` with the mana `player` lacks of `times` what it has at `full`.
fn refilled(mut state: GameState, player: PlayerId, full: &GameState, times: usize) -> GameState {
    let seat = player.0 as usize;
    let full = &full.players[seat].mana_pool;
    for unit in (0..times).flat_map(|_| full.units()) {
        let held = state.players[seat].mana_pool.count_color(unit.color);
        if held < times * full.count_color(unit.color) {
            state.add_mana_to_pool(player, unit);
        }
    }
    state
}

/// Moves each player's life in `state` by `times` the `change` of one repetition.
fn move_life(state: &mut GameState, change: &[(i32, u32)], times: usize) {
    for (seat, (life, lost)) in zip(&mut state.players, change) {
        seat.life += life * times as i32;
        seat.life_lost_this_turn += lost * times as u32;
    }
}

/// A play made to its end.
struct Played {
    state: GameState,
    actions: Vec<GameAction>,
    /// The mana it left.
    left: usize,
    /// The first target it chose.
    aimed: Option<TargetRef>,
    /// Whether its effect tapped a permanent.
    taps: bool,
}

impl Played {
    /// No play yet, from `state`.
    fn none(state: GameState) -> Self {
        Played {
            state,
            actions: Vec::new(),
            left: 0,
            aimed: None,
            taps: false,
        }
    }
}

/// Plays made in order. The first is of no action, the game before them.
type Line = Vec<Rc<Played>>;

/// The game `line` leaves.
fn end(line: &[Rc<Played>]) -> &GameState {
    &line[line.len() - 1].state
}

/// The first action of each play of `line`.
fn plays_of(line: &[Rc<Played>]) -> impl Iterator<Item = &GameAction> {
    line.iter().filter_map(|played| played.actions.first())
}

/// The game the proposer plays its cards out on.
struct Table<'a> {
    offer: &'a GameState,
    player: PlayerId,
    work: &'a Work,
    goals: &'a Goals,
    /// The offer's own game, with the mana of the loop's end.
    board: GameState,
    /// The last frame walked, and those just before it, latest first.
    last: GameState,
    kept: VecDeque<GameState>,
    /// How many repetitions were walked, and how many the offer has past them.
    walked: usize,
    past: usize,
    /// What each repetition past them changes in each player's life and life lost.
    change: Vec<(i32, u32)>,
    /// The loop's own permanents.
    own: HashSet<ObjectId>,
}

impl<'a> Table<'a> {
    /// Performs the repetitions of `offer`, `most` of them, and notes in `goals` what each does.
    fn of(
        offer: &'a GameState,
        player: PlayerId,
        most: usize,
        work: &'a Work,
        goals: &'a mut Goals,
    ) -> Result<Self, NotInFull> {
        let WaitingFor::LoopShortcut { period, .. } = &offer.waiting_for else {
            return Err(NotInFull);
        };
        let walked = most.clamp(1, MOST_WALKED);
        let mut walk = frames(offer, walked, work);
        let start = walk.next().ok_or(NotInFull)?;
        goals.0.push(life_goals(&start, player));
        let (mut last, mut kept, mut change) = (start.clone(), VecDeque::new(), Vec::new());
        for frame in walk {
            goals.0.push(life_goals(&frame, player));
            change = zip(&frame.players, &last.players)
                .map(|(is, was)| {
                    let lost = is.life_lost_this_turn - was.life_lost_this_turn;
                    (is.life - was.life, lost)
                })
                .collect();
            kept.push_front(std::mem::replace(&mut last, frame));
            kept.truncate(KEPT);
        }
        if goals.0.len() <= walked {
            return Err(NotInFull);
        }
        // Past the last frame, each repetition moves life as the one before it did.
        let mut after = last.clone();
        for _ in walked..most {
            move_life(&mut after, &change, 1);
            goals.0.push(life_goals(&after, player));
        }
        let own = (period.proposer_plays(player, offer)).filter_map(|play| match play {
            GameAction::ActivateAbility { source_id, .. } => Some(source_id),
            _ => None,
        });
        let shares = most.div_ceil(walked).min(2);
        Ok(Table {
            offer,
            player,
            work,
            goals,
            // Past the last frame, a cost it can't pay only has to be seen.
            board: refilled(start, player, &last, shares),
            last,
            kept,
            walked,
            past: most.saturating_sub(walked),
            change,
            own: own.collect(),
        })
    }

    /// The frames walked, as they are asked for.
    fn frames(&self) -> impl Iterator<Item = GameState> + '_ {
        frames(self.offer, self.walked, self.work)
    }

    /// The count that pays for all the proposer has to do with the loop's mana.
    fn count(&self) -> Result<usize, NotInFull> {
        let mut lands = plays_at(&self.board, self.work);
        lands.retain(|play| matches!(play, GameAction::PlayLand { .. }));
        let wins_by_then = |frame| self.has_winning_line(&frame, &lands);
        // No frame has more mana or life than the board.
        let by_a_line = (self.has_winning_line(&self.board, &lands))
            .then(|| self.frames().position(wins_by_then))
            .flatten();
        let can_win = !player_has_cant_win(self.offer, self.player);
        let wins =
            |goals: &Vec<LifeGoal>| goals.iter().any(|goal| goal.wins && goal.is_met(can_win));
        let by_life = self.goals.0.iter().position(wins);
        match by_life.into_iter().chain(by_a_line).min() {
            Some(count) => Ok(count),
            None => self.price(),
        }
    }

    /// Whether the proposer has a line that wins from `frame`, or once it has played one of
    /// `lands`.
    fn has_winning_line(&self, frame: &GameState, lands: &[GameAction]) -> bool {
        let wins = |frame: &GameState| {
            self.work.look_over(frame);
            let admission = |state: &GameState, action: &GameAction| {
                crate::search::root_action_is_admitted(state, self.player, action)
            };
            let issued = super::admitted_priority_actions(frame, &admission);
            let is_tried = |play: &&GameAction| {
                !matches!(play, GameAction::PlayLand { .. } | GameAction::PassPriority)
            };
            let tried = issued.iter().filter(is_tried).count();
            // For the list above and the search below.
            self.work.spend(tried * (75 + frame.objects.len() / 6));
            !self.work.is_out()
                && super::find_lethal_line(frame, self.player, &issued, &admission).is_some()
        };
        wins(frame)
            || (lands.iter()).any(|land| (self.replay(frame, [land])).is_some_and(|at| wins(&at)))
    }

    /// The first frame that keeps every life goal and pays for the line that needs the most.
    fn price(&self) -> Result<usize, NotInFull> {
        // A later line is only asked about from the frame that the lines before it reached.
        let mut reached = self.frames().enumerate().peekable();
        let mut begun = HashSet::new();
        // What the plays before the offer left is none of a play's doing.
        let mut board = self.board.clone();
        settle_play(&mut board);
        board.unimplemented_oracle_ids.clear();
        let mut starts = vec![vec![Rc::new(Played::none(self.renewed(board)))]];
        while let Some(start) = starts.pop() {
            let mut lines: Vec<Line> = Vec::new();
            // By the mana each leaves: the dearest play first, then the cheapest first.
            for comes_before in [usize::lt, usize::ge] {
                let line = self.play_out(start.clone(), comes_before)?;
                if !(lines.iter()).any(|other| plays_of(other).eq(plays_of(&line))) {
                    self.walk_to_pay(&line, &mut reached)?;
                    lines.push(line);
                }
            }
            for line in &lines {
                starts.extend(self.left_out(line, start.len(), &mut begun)?);
            }
        }
        reached.peek().map(|(n, _)| *n).ok_or(NotInFull)
    }

    /// A line for each play that `line` doesn't make from its play `from` on, begun where the play
    /// was listed, but for those in `begun`.
    fn left_out(
        &self,
        line: &[Rc<Played>],
        from: usize,
        begun: &mut HashSet<Vec<String>>,
    ) -> Result<Vec<Line>, NotInFull> {
        let mut starts = Vec::new();
        for step in from..line.len() {
            begun.insert(self.kinds(plays_of(&line[..=step])));
            let before = &line[..step];
            for play in plays_at(end(before), self.work) {
                let is_new = !plays_of(line).any(|made| *made == play)
                    && begun.insert(self.kinds(plays_of(before).chain([&play])));
                if is_new {
                    let played = self.try_play(before, &play)?;
                    starts.extend(played.map(|one| [before, &[Rc::new(one)]].concat()));
                }
            }
        }
        Ok(starts)
    }

    /// What `plays` are, in no order. Two cards in hand of one name are alike.
    fn kinds<'p>(&self, plays: impl Iterator<Item = &'p GameAction>) -> Vec<String> {
        let kind = |play: &GameAction| {
            let card = (play.source_object()).and_then(|id| self.board.objects.get(&id));
            match (play, card.filter(|card| card.zone == Zone::Hand)) {
                (GameAction::CastSpell { .. }, Some(card)) => card.name.clone(),
                (GameAction::ActivateAbility { ability_index, .. }, Some(card)) => {
                    format!("{} {ability_index}", card.name)
                }
                _ => format!("{play:?}"),
            }
        };
        let mut kinds: Vec<_> = plays.map(kind).collect();
        kinds.sort_unstable();
        kinds
    }

    /// `frame` once the proposer makes `actions` in order, when it can and doesn't lose by it.
    fn replay<'p>(
        &self,
        frame: &GameState,
        actions: impl IntoIterator<Item = &'p GameAction>,
    ) -> Option<GameState> {
        let mut at = frame.clone();
        for action in actions {
            if !can_pay_what_is_asked(&at) {
                return None;
            }
            self.work.act(&mut at, action.clone()).ok()?;
        }
        is_alive(&at, self.player).then_some(at)
    }

    /// Steps `reached` on to the first frame that keeps every life goal, pays for `line` and has it
    /// do what it does at the loop's end.
    fn walk_to_pay(
        &self,
        line: &[Rc<Played>],
        reached: &mut Peekable<impl Iterator<Item = (usize, GameState)>>,
    ) -> Result<(), NotInFull> {
        let player = self.player;
        // A goal the line itself brings has no count yet.
        let goals = |state: &GameState| life_goals(state, player).len();
        if awaits_life(line, player) || goals(end(line)) > goals(&line[0].state) {
            return Err(NotInFull);
        }
        let actions = || line.iter().flat_map(|played| &played.actions);
        // The line may take away what keeps the proposer from winning.
        let can_win = true;
        let pays = |(n, frame): &(usize, GameState)| {
            self.goals.all_hold(*n, can_win) && self.replay(frame, actions()).is_some()
        };
        while reached.next_if(|one| !pays(one)).is_some() {}
        let (n, frame) = reached.peek().ok_or(NotInFull)?;
        // With the same mana at two frames, only what the loop did differs, not what pays.
        let at = |frame: &GameState| {
            let full = refilled(frame.clone(), player, &self.board, 1);
            self.replay(&full, actions())
        };
        // The last frame at which the line can be played.
        let later = ((0..=self.past).rev())
            .take_while(|_| !self.work.is_out())
            .find_map(|past| at(&self.last_and(past)))
            .or_else(|| self.kept.iter().take(self.walked - n).find_map(at))
            .or_else(|| (self.frames().skip(*n)).filter_map(|one| at(&one)).last())
            .ok_or(NotInFull)?;
        // CR 601.2c: less life may give a card its first target.
        let offered = |state: &GameState| -> HashSet<_> {
            let kind = |play: GameAction| {
                let source = play.source_object().and_then(|id| state.objects.get(&id));
                let index = match play {
                    GameAction::ActivateAbility { ability_index, .. } => Some(ability_index),
                    _ => None,
                };
                let name = source.map(|source| source.name.clone());
                (name, index, std::mem::discriminant(&play))
            };
            plays_at(state, self.work).into_iter().map(kind).collect()
        };
        if !offered(&self.renewed(later.clone())).is_subset(&offered(end(line))) {
            return Err(NotInFull);
        }
        let does_as_later = |frame: &GameState| {
            self.work.look_over(frame);
            at(frame).is_some_and(|now| {
                same_objects(&now, &later, player)
                    && same_but_for_objects(&now, &later, player)
                    && zip(due(&now, player), due(&later, player)).all(|(now, later)| now || !later)
            })
        };
        if !does_as_later(frame) {
            // What the last frame walked doesn't do yet, only one past it does.
            if self.past > 0 && !does_as_later(&self.last) {
                return Err(NotInFull);
            }
            reached.next();
            let differs = |one: &(usize, GameState)| !(pays(one) && does_as_later(&one.1));
            while reached.next_if(differs).is_some() {}
        }
        reached.peek().map(|_| ()).ok_or(NotInFull)
    }

    /// The last frame walked, with `past` more repetitions' change of life.
    fn last_and(&self, past: usize) -> GameState {
        let mut state = self.last.clone();
        if past > 0 {
            self.work.look_over(&state);
            move_life(&mut state, &self.change, past);
            mark_layers_full(&mut state);
            flush_layers(&mut state);
        }
        state
    }

    /// `line` and the plays that each change something after it. Of the plays whose turn it is, the
    /// one whose mana left `comes_before` that of every other is made first.
    fn play_out(
        &self,
        mut line: Line,
        comes_before: fn(&usize, &usize) -> bool,
    ) -> Result<Line, NotInFull> {
        loop {
            let state = end(&line);
            if self.keeps_mana_back(state) {
                return Err(NotInFull);
            }
            let turn = |play: &GameAction| turn_to_play(state, play);
            let mut plays = plays_at(state, self.work);
            plays.sort_by_key(turn);
            let mut next: Option<Played> = None;
            for alike in plays.chunk_by(|a, b| turn(a) == turn(b)) {
                for play in alike {
                    let Some(played) = self.try_play(&line, play)? else {
                        continue;
                    };
                    if (next.as_ref()).is_none_or(|next| comes_before(&played.left, &next.left)) {
                        next = Some(played);
                    }
                }
                if next.is_some() {
                    break;
                }
            }
            let Some(played) = next else {
                return Ok(line);
            };
            line.push(Rc::new(played));
        }
    }

    /// `play` after those of `line`, with the answers that cost the most mana of those where it
    /// changes something, if any does.
    fn try_play(
        &self,
        line: &[Rc<Played>],
        play: &GameAction,
    ) -> Result<Option<Played>, NotInFull> {
        let state = end(line);
        if aims_by_life(state, play) {
            return Err(NotInFull);
        }
        let seen: Vec<&GameState> = line.iter().map(|played| &played.state).collect();
        let mut dearest: Option<Played> = None;
        let mut answers = Answers::default();
        loop {
            match finish(state, self.player, play.clone(), &mut answers, self.work) {
                Err(Stop::Unknown) if !pays_for_nothing(state, play) => return Err(NotInFull),
                Err(Stop::Unpaid) => return Err(NotInFull),
                Err(_) => {}
                Ok(made)
                    if shows_hidden_cards(state, &made.state)
                        || comes_in_ready_at_less_life(&made.state, play) =>
                {
                    return Err(NotInFull)
                }
                Ok(mut made) => {
                    made.left = made.state.players[self.player.0 as usize].mana_pool.total();
                    made.state = self.renewed(made.state);
                    self.work.look_over(&made.state);
                    // Whose life total to move, of two that cost the same, can't be told.
                    if dearest.as_ref().is_some_and(|other| {
                        made.left == other.left
                            && lives(&made.state) != lives(&other.state)
                            && reads_life(&play.source_object().map(|id| &state.objects[&id]))
                    }) {
                        return Err(NotInFull);
                    }
                    // CR 601.2f: a target may cost more to choose.
                    if (dearest.as_ref()).is_none_or(|other| made.left < other.left)
                        && (made.taps
                            || counts_its_uses(state, play)
                            || play_changes_something(state, &made.state, &seen, self.player))
                    {
                        dearest = Some(made);
                    }
                }
            }
            if !answers.step() {
                break;
            }
        }
        // The same play at the same target, again, has no end.
        let is_again = |made: &Played| {
            (line.iter()).any(|one| one.actions.first() == Some(play) && one.aimed == made.aimed)
        };
        if dearest.as_ref().is_some_and(is_again) {
            return Err(NotInFull);
        }
        Ok(dearest)
    }

    /// `state` with the loop's mana again, and the loop's permanents ready to make it. A land that
    /// paid stays tapped: the loop doesn't untap it.
    fn renewed(&self, state: GameState) -> GameState {
        let mut state = refilled(state, self.player, &self.board, 1);
        for id in &self.own {
            let source = state.objects.get_mut(id).filter(|source| {
                source.zone == Zone::Battlefield
                    && source.controller == self.player
                    && source.abilities.iter().any(is_mana_ability)
            });
            if let Some(source) = source {
                source.tapped = false;
            }
        }
        state
    }

    /// CR 605.3a: whether a card of the proposer's makes mana that only it can choose to make.
    fn keeps_mana_back(&self, state: &GameState) -> bool {
        let (player, gates) = (self.player, ManaActivationGates::compute(state));
        let only_by_choice = |id: ObjectId, index: usize, ability: &AbilityDefinition| {
            is_mana_ability(ability)
                && auto_tap_never_activates(state, player, id, ability, &gates)
                && can_activate_mana_ability_now_gated(state, player, id, index, ability, &gates)
        };
        permanents(state)
            .filter(|object| object.controller == player && !self.own.contains(&object.id))
            .any(|object| {
                (object.abilities.iter().enumerate())
                    .any(|(index, ability)| only_by_choice(object.id, index, ability))
            })
    }
}

/// The plays `frame`'s priority offers, with one land of each name.
fn plays_at(frame: &GameState, work: &Work) -> Vec<GameAction> {
    work.look_over(frame);
    let mut names = HashSet::new();
    let mut plays = flat_priority_actions(frame);
    plays.retain(|play| match play {
        GameAction::PlayLand { object_id, .. } => names.insert(&frame.objects[object_id].name),
        play => !matches!(play, GameAction::PassPriority),
    });
    plays
}

/// Where `play` comes in an order: cards a permanent's ability may read before the ability, and
/// what may take permanents away last.
fn turn_to_play(state: &GameState, play: &GameAction) -> u8 {
    match play {
        GameAction::PlayLand { .. } | GameAction::CompanionToHand => 0,
        GameAction::CastSpell { object_id, .. } => {
            let kinds = &state.objects[object_id].card_types.core_types;
            let leaves = |kind| matches!(kind, &CoreType::Instant | &CoreType::Sorcery);
            1 + 2 * u8::from(kinds.iter().any(leaves))
        }
        GameAction::ActivateAbility { .. } => 2,
        _ => 3,
    }
}

/// CR 116.2a: whether `play` is a land that comes in tapped, so that it pays for nothing, and
/// nothing else acts on that.
fn pays_for_nothing(state: &GameState, play: &GameAction) -> bool {
    let GameAction::PlayLand { object_id, .. } = play else {
        return false;
    };
    let mut after = state.clone();
    if apply_as_current_for_simulation(&mut after, play.clone()).is_err() {
        return false;
    }
    let ordered = match &after.waiting_for {
        WaitingFor::OrderTriggers { triggers, .. } => triggers.as_slice(),
        _ => &[],
    };
    let mut acting = (after.stack.iter().map(|entry| entry.source_id))
        .chain(after.pending_trigger.iter().map(|one| one.source_id))
        .chain(ordered.iter().map(|one| one.source_id));
    acting.all(|source| source == *object_id)
        && (after.objects.get(object_id))
            .is_some_and(|land| land.zone == Zone::Battlefield && land.tapped)
}

/// CR 614.1d: whether `play` left at `after` a tapped land that comes in untapped at less life, where
/// it may pay for what no line begun here has.
fn comes_in_ready_at_less_life(after: &GameState, play: &GameAction) -> bool {
    let GameAction::PlayLand { object_id, .. } = play else {
        return false;
    };
    (after.objects.get(object_id))
        .is_some_and(|land| land.tapped && reads_life(&land.replacement_definitions))
}

/// CR 608.2c: whether `play` is an ability that does something else at one of its later uses.
fn counts_its_uses(state: &GameState, play: &GameAction) -> bool {
    use AbilityCondition::AbilityUseCountThisTurn;
    let GameAction::ActivateAbility {
        source_id,
        ability_index,
        ..
    } = play
    else {
        return false;
    };
    (state.objects[source_id].abilities.get(*ability_index)).is_some_and(|ability| {
        chain(ability).any(|step| matches!(step.condition, Some(AbilityUseCountThisTurn { .. })))
    })
}

/// CR 601.2c: whether a life total limits what the card or ability `play` uses can target.
fn aims_by_life(state: &GameState, play: &GameAction) -> bool {
    let card = play.source_object().and_then(|id| state.objects.get(&id));
    let abilities = card.iter().flat_map(|card| card.abilities.iter());
    (abilities.flat_map(chain))
        .filter_map(|step| step.effect.target_filter())
        .any(reads_life)
}

/// CR 205.4c: whether the card `id` is a basic land.
fn is_basic(state: &GameState, id: &ObjectId) -> bool {
    let kinds = &state.objects[id].card_types;
    kinds.supertypes.contains(&Supertype::Basic)
}

/// CR 400.2: whether what `after` holds depends on a card nobody could see, or on chance.
fn shows_hidden_cards(before: &GameState, after: &GameState) -> bool {
    after.rng.outcome_draws() != before.rng.outcome_draws()
        || zip(&before.players, &after.players).any(|(was, is)| {
            // CR 800.4a: a player who leaves takes its library along.
            (was.library.iter())
                .filter(|id| !is.is_eliminated && !is.library.contains(id))
                .any(|id| {
                    !(after.objects.get(id)).is_some_and(|card| {
                        card.zone == Zone::Battlefield && card.tapped && is_basic(after, id)
                    })
                })
        })
}

/// Why a play was not made.
enum Stop {
    /// The engine doesn't take it.
    Refused,
    /// It leaves too little mana for what an opponent's effect asks, and is countered.
    Short,
    /// It leaves too little for that, but happens all the same.
    Unpaid,
    /// An X that does nothing where a smaller one, this, does.
    Matches(u32),
    /// It asks for a choice this doesn't make, or shows what the proposer can't know.
    Unknown,
}

/// The answers to give at the prompts of a play that each have several.
#[derive(Default)]
struct Answers {
    /// Which answer to give at each, and how many it has.
    picks: Vec<(usize, usize)>,
    /// How many of these prompts the play has asked.
    asked: usize,
    /// Whether to leave each tax unpaid that counters nothing.
    refuses: bool,
}

impl Answers {
    /// The one of `given` to give at the next such prompt.
    fn take(&mut self, given: Vec<GameAction>) -> Option<GameAction> {
        if self.asked == self.picks.len() {
            self.picks.push((0, given.len()));
        }
        let (pick, _) = self.picks[self.asked];
        self.asked += 1;
        given.into_iter().nth(pick)
    }

    /// Steps on to the next answers, for the play made anew, if there are any not given yet.
    fn step(&mut self) -> bool {
        self.asked = 0;
        while let Some((pick, picks)) = self.picks.pop() {
            if pick + 1 < picks {
                self.picks.push((pick + 1, picks));
                return true;
            }
        }
        false
    }
}

/// CR 117.3d: `action` at `state` and what it leads to, until `player` has priority with an empty
/// stack and everyone else has passed, with the given `answers`.
fn finish(
    state: &GameState,
    player: PlayerId,
    action: GameAction,
    answers: &mut Answers,
    work: &Work,
) -> Result<Played, Stop> {
    let mut made = Played::none(state.clone());
    let tapped = |state: &GameState| permanents(state).filter(|object| object.tapped).count();
    made.state.unimplemented_oracle_ids.clear();
    let mut next = action;
    for _ in 0..MOST_ACTIONS {
        made.actions.push(next.clone());
        let (resolves, before) = (next == GameAction::PassPriority, tapped(&made.state));
        work.act(&mut made.state, next)?;
        // CR 601.2h: costs are paid before anyone passes.
        made.taps |= resolves && tapped(&made.state) > before;
        next = match answer(&made, player, answers, work)? {
            Some(next) => next,
            None => {
                settle_play(&mut made.state);
                return Ok(made);
            }
        };
        if let GameAction::ChooseTarget { target } = &next {
            made.aimed = made.aimed.or_else(|| target.clone());
        }
    }
    Err(Stop::Unknown)
}

/// What the player asked next does after what is `made` of a play of `player`'s; `None` once the
/// play has come to its end.
fn answer(
    made: &Played,
    player: PlayerId,
    answers: &mut Answers,
    work: &Work,
) -> Result<Option<GameAction>, Stop> {
    let state = &made.state;
    let answer = match &state.waiting_for {
        // CR 104.2a: a game that ends is a play's end too.
        WaitingFor::GameOver { winner } if *winner == Some(player) => return Ok(None),
        // CR 800.4a: a game of more than two goes on without it.
        _ if !is_alive(state, player) => return Err(Stop::Refused),
        WaitingFor::Priority { player: seat } if *seat == player && state.stack.is_empty() => {
            // What the engine can't resolve may still be of use.
            let is_known = state.unimplemented_oracle_ids.is_empty();
            return is_known.then_some(None).ok_or(Stop::Unknown);
        }
        WaitingFor::Priority { player: seat }
            if *seat == player || !can_be_answered(state, player) =>
        {
            Some(GameAction::PassPriority)
        }
        // CR 118.12a: an opponent's "you may, unless they pay" asks the opponent first.
        WaitingFor::OptionalEffectChoice {
            player: seat,
            source_id,
            ..
        } if *seat != player
            && (state.objects.get(source_id))
                .is_some_and(|source| triggers(source).any(|one| one.unless_pay.is_some())) =>
        {
            Some(GameAction::DecideOptionalEffect { accept: true })
        }
        // CR 603.3b: the order in which an opponent's triggers resolve changes no price.
        WaitingFor::OrderTriggers {
            player: seat,
            triggers,
        } if *seat != player => Some(GameAction::OrderTriggers {
            order: (0..triggers.len()).collect(),
        }),
        prompt if prompt.acting_player() != Some(player) => None,
        WaitingFor::TargetSelection { selection, .. }
        | WaitingFor::TriggerTargetSelection { selection, .. } => {
            aim(state, player, selection, answers)
        }
        WaitingFor::ChooseXValue { max, .. } => {
            let value = match x_end(state, player, *max, work) {
                Err(Stop::Matches(value)) => value,
                end => end?,
            };
            Some(GameAction::ChooseX { value })
        }
        WaitingFor::UnlessPayment {
            cost: AbilityCost::Mana { .. },
            pending_effect,
            ..
        } if is_opponent(state, player, pending_effect.controller) => {
            // CR 118.12a: only a counter keeps the play from happening.
            let counters = matches!(pending_effect.effect, Effect::Counter { .. });
            let pay = counters || !answers.refuses;
            if pay && !can_pay_what_is_asked(state) {
                return Err(if counters { Stop::Short } else { Stop::Unpaid });
            }
            Some(GameAction::PayUnlessCost { pay })
        }
        // CR 701.23a: a basic land put onto the battlefield tapped pays for nothing here.
        WaitingFor::SearchChoice { cards, .. } if !cards.iter().all(|id| is_basic(state, id)) => {
            None
        }
        // The engine lets an even split be divided freely (#13076).
        WaitingFor::DistributeAmong {
            unit: DistributionUnit::EvenSplitDamage,
            targets,
            ..
        } if targets.len() > 1 => None,
        // How a division is made only changes whether an X is enough.
        WaitingFor::DistributeAmong { .. } | WaitingFor::SearchChoice { .. }
            if !matches!(made.actions[0], GameAction::ChooseX { .. }) =>
        {
            given(state).next()
        }
        WaitingFor::DistributeAmong { .. }
        | WaitingFor::SearchChoice { .. }
        | WaitingFor::ReplacementChoice { .. }
        | WaitingFor::PhyrexianPayment { .. } => answers.take(given(state).collect()),
        _ => None,
    };
    answer.map(Some).ok_or(Stop::Unknown)
}

/// The answers the engine gives to `state`'s prompt, but for taking the play back.
fn given(state: &GameState) -> impl Iterator<Item = GameAction> {
    (candidate_actions(state).into_iter())
        .map(|candidate| candidate.action)
        .filter(|action| *action != GameAction::CancelCast)
}

/// The target `player` chooses next at `state`, its opponents' first; `None` when an X spell for
/// several targets can't take all that oppose it.
fn aim(
    state: &GameState,
    player: PlayerId,
    selection: &TargetSelectionProgress,
    answers: &mut Answers,
) -> Option<GameAction> {
    let opposing = |target: &TargetRef| match target {
        TargetRef::Player(seat) => is_opponent(state, player, *seat),
        TargetRef::Object(id) => (state.objects.get(id))
            .is_some_and(|object| is_opponent(state, player, object.controller)),
    };
    // X is already a number in the cost if it was chosen first.
    let x_slots = match &state.waiting_for {
        WaitingFor::TargetSelection {
            pending_cast,
            target_slots,
            ..
        } if pending_cast.activation_ability_index.is_none()
            && x_shard_count(&state.objects[&pending_cast.object_id].base_mana_cost) > 0 =>
        {
            target_slots.len()
        }
        _ => 0,
    };
    let mut targets: Vec<TargetRef> = (selection.current_legal_targets.iter())
        .filter(|target| !selection.selected_slots.contains(&Some((*target).clone())))
        .filter(|target| x_slots == 0 || opposing(target))
        .cloned()
        .collect();
    targets.sort_by_key(|target| !opposing(target));
    let mut aims = (targets.into_iter()).map(|target| GameAction::ChooseTarget {
        target: Some(target),
    });
    let aim = if x_slots > 1 {
        if aims.len() > x_slots - selection.current_slot {
            return None;
        }
        aims.next()
    } else {
        answers.take(aims.collect())
    };
    Some(aim.unwrap_or(GameAction::ChooseTarget { target: None }))
}

/// CR 118.12a: whether the mana `state` asks a player for can be paid. The engine takes a "yes"
/// that can't be for a "no".
fn can_pay_what_is_asked(state: &GameState) -> bool {
    match &state.waiting_for {
        WaitingFor::UnlessPayment {
            player,
            cost: AbilityCost::Mana { cost },
            pending_effect,
            ..
        } => can_pay_cost_after_auto_tap(state, *player, pending_effect.source_id, cost),
        _ => true,
    }
}

/// CR 117.7: whether an opponent of `player`'s has a permanent whose ability can aim at the top of
/// the stack.
fn can_be_answered(state: &GameState, player: PlayerId) -> bool {
    let Some(top) = state.stack.back() else {
        return false;
    };
    permanents(state)
        .filter(|object| is_opponent(state, player, object.controller))
        .any(|object| {
            (object.abilities.iter())
                .filter(|ability| ability.kind == AbilityKind::Activated)
                .filter_map(|ability| ability.effect.target_filter())
                .any(|aim| {
                    find_legal_targets(state, aim, object.controller, object.id)
                        .contains(&TargetRef::Object(top.id))
                })
        })
}

fn permanents(state: &GameState) -> impl Iterator<Item = &GameObject> {
    (state.battlefield.iter()).filter_map(|id| state.objects.get(id))
}

fn triggers(object: &GameObject) -> impl Iterator<Item = &TriggerDefinition> {
    (object.trigger_definitions.iter_all()).map(|entry| entry.definition())
}

/// The triggers of `player`'s permanents, each with its own.
fn triggers_of(
    state: &GameState,
    player: PlayerId,
) -> impl Iterator<Item = (&GameObject, &TriggerDefinition)> {
    permanents(state)
        .filter(move |object| object.controller == player)
        .flat_map(|object| triggers(object).map(move |trigger| (object, trigger)))
}

/// `ability` and what it does after that.
fn chain(ability: &AbilityDefinition) -> impl Iterator<Item = &AbilityDefinition> {
    std::iter::successors(Some(ability), |step| step.sub_ability.as_deref())
}

/// Each player's life total, 0 for less.
fn lives(state: &GameState) -> Vec<i32> {
    state.players.iter().map(|seat| seat.life.max(0)).collect()
}

/// A life total that a trigger asks for before it earns its player something to run the loop for.
struct LifeGoal {
    /// Whether that is the game.
    wins: bool,
    holds: bool,
}

impl LifeGoal {
    /// Whether it holds and is one: a win is none for a player who can't win (CR 101.2).
    fn is_met(&self, can_win: bool) -> bool {
        self.holds && (can_win || !self.wins)
    }
}

/// The life totals that earn `player` the game, an extra turn or a transformation from `frame`.
fn life_goals(frame: &GameState, player: PlayerId) -> Vec<LifeGoal> {
    let earns = |effect: &Effect| match effect {
        Effect::WinTheGame { .. } => Some(true),
        Effect::ExtraTurn { .. } | Effect::Transform { .. } => Some(false),
        _ => None,
    };
    triggers_of(frame, player)
        .filter_map(|(object, trigger)| {
            let ability = trigger.execute.as_deref()?;
            let wins = (chain(ability).filter_map(|step| earns(&step.effect))).max()?;
            let holds = due_life_total(frame, object, trigger)?;
            Some(LifeGoal { wins, holds })
        })
        .collect()
}

/// Whether `condition` compares a life total.
fn is_of_life(condition: &TriggerCondition) -> bool {
    let TriggerCondition::QuantityComparison { lhs, .. } = condition else {
        return false;
    };
    let QuantityExpr::Ref { qty } = lhs else {
        return false;
    };
    matches!(qty, QuantityRef::LifeTotal { .. })
}

/// CR 603.4: whether `trigger`'s life condition holds at `frame`, and what it asks to be paid can
/// be paid without the loop's mana; `None` when it has no such condition, or when its step does
/// not come before an opponent's turn could change that life.
fn due_life_total(
    frame: &GameState,
    object: &GameObject,
    trigger: &TriggerDefinition,
) -> Option<bool> {
    let condition = (trigger.condition.as_ref()).filter(|asked| is_of_life(asked))?;
    let player = object.controller;
    if !comes_first(frame, player, trigger) {
        return None;
    }
    let payable = match &*trigger.execute.as_deref()?.effect {
        Effect::PayCost {
            cost: AbilityCost::Mana { cost },
            ..
        } => {
            // CR 500.5: the loop's mana is gone by that step.
            let mut later = frame.clone();
            later.players[player.0 as usize].mana_pool.clear();
            can_pay_cost_after_auto_tap(&later, player, object.id, cost)
        }
        _ => true,
    };
    Some(holds(frame, object, condition)? && payable)
}

/// Whether the turn about to begin at `frame` is `player`'s.
fn comes_next(frame: &GameState, player: PlayerId) -> bool {
    frame.phase == Phase::End && next_player_in_turn_order(frame, frame.active_player) == player
}

/// CR 603.2b: whether `trigger` of `player`'s is for a step that comes before an opponent's next
/// turn.
fn comes_first(frame: &GameState, player: PlayerId, trigger: &TriggerDefinition) -> bool {
    let is_own = frame.active_player == player;
    let this_turn = match trigger.constraint {
        Some(TriggerConstraint::OnlyDuringYourTurn) => is_own,
        Some(TriggerConstraint::OnlyDuringOpponentsTurn) => !is_own,
        _ => true,
    };
    trigger.mode == TriggerMode::Phase
        && (trigger.phase)
            .is_some_and(|step| comes_next(frame, player) || (this_turn && frame.phase < step))
}

/// CR 603.4: whether `condition` of `object`'s trigger, a comparison of amounts, holds at `state`.
fn holds(state: &GameState, object: &GameObject, condition: &TriggerCondition) -> Option<bool> {
    let TriggerCondition::QuantityComparison {
        lhs,
        comparator,
        rhs,
    } = condition
    else {
        return None;
    };
    let read = |side| resolve_quantity(state, side, object.controller, object.id);
    Some(comparator.evaluate(read(lhs), read(rhs)))
}

/// CR 603.4: whether each comparison holds that a trigger of `player`'s permanents at some step asks
/// for, but for those of a life total, which [`due_life_total`] judges.
fn due(state: &GameState, player: PlayerId) -> Vec<bool> {
    triggers_of(state, player)
        .filter(|(_, trigger)| trigger.mode == TriggerMode::Phase)
        .filter_map(|(object, trigger)| {
            let condition = (trigger.condition.as_ref()).filter(|asked| !is_of_life(asked))?;
            holds(state, object, condition)
        })
        .collect()
}

/// Whether something of `player`'s that none of `line` could do, but a later step before an
/// opponent's turn lets it, does something by a life total or life lost.
fn awaits_life(line: &[Rc<Played>], player: PlayerId) -> bool {
    let state = end(line);
    let is_next = comes_next(state, player);
    let own_turn = is_next || state.active_player == player;
    let attacks = is_next || (own_turn && state.phase < Phase::EndCombat);
    let trigger_waits = |object: &GameObject, trigger: &TriggerDefinition| {
        let zones = &trigger.trigger_zones;
        let functions =
            zones.contains(&object.zone) || (zones.is_empty() && object.zone == Zone::Battlefield);
        let enters = trigger.mode == TriggerMode::ChangesZone
            && trigger.destination == Some(Zone::Battlefield)
            && trigger.valid_card == Some(TargetFilter::SelfRef);
        functions
            && if trigger.mode == TriggerMode::Phase {
                comes_first(state, player, trigger)
                    && due_life_total(state, object, trigger).is_none()
                    && trigger_reads_players(object, trigger)
            } else {
                attacks && !enters && reads_life(trigger)
            }
    };
    let ability_waits = |object: &GameObject, index: usize, ability: &AbilityDefinition| {
        use ActivationRestriction::{DuringCombat, RequiresCondition};
        let mut limits = ability.activation_restrictions.iter();
        let waits = is_next
            || own_turn && limits.any(|one| matches!(one, DuringCombat | RequiresCondition { .. }));
        ability.kind == AbilityKind::Activated
            && object.zone == ability.activation_zone.unwrap_or(Zone::Battlefield)
            && waits
            && reads_life(ability)
            && !(line.iter())
                .any(|played| can_activate_ability_now(&played.state, player, object.id, index))
    };
    (state.delayed_triggers.iter())
        .any(|one| one.controller == player && effect_reads_players(&one.ability))
        || (state.objects.values())
            .filter(|object| object.controller == player)
            .any(|object| {
                triggers(object).any(|trigger| trigger_waits(object, trigger))
                    || (object.abilities.iter().enumerate())
                        .any(|(index, ability)| ability_waits(object, index, ability))
                    || (is_next
                        && matches!(object.zone, Zone::Hand | Zone::Command)
                        && reads_life(object))
            })
}

/// A game an X can leave, and what is [`standing`] in it.
type End = (HashSet<TargetRef>, GameState);

/// Whether two games are the same after a play of a player's.
type Comparison = fn(&GameState, &GameState, PlayerId) -> bool;

/// The least X that takes out as many opposing permanents and players as `most` does, asked at
/// `player`'s own X prompt. Refused when `most` takes out none; unknown when anything but
/// damage and life already lost still grows with X.
fn x_end(state: &GameState, player: PlayerId, most: u32, work: &Work) -> Result<u32, Stop> {
    let WaitingFor::ChooseXValue { min, .. } = state.waiting_for else {
        return Err(Stop::Unknown);
    };
    let ends_when = |x: u32, refuses: bool| {
        let answers = Answers {
            refuses,
            ..Answers::default()
        };
        ends_of(x, state, player, answers, work)
    };
    let ends = |x: u32| ends_when(x, false);
    // CR 601.2f + CR 118.12a: a target chosen after X may cost more, or be taxed, which the
    // greatest X leaves no mana for.
    let mut unpaid = Vec::new();
    let (greatest, best) = ((min..=most).rev().map(|x| (x, ends(x))))
        .find(|(x, found)| match found {
            Err(Stop::Unpaid) => {
                unpaid.push(*x);
                false
            }
            Ok(ends) => !ends.is_empty(),
            Err(_) => true,
        })
        .ok_or(Stop::Unknown)?;
    let mut best = best?;
    if min >= greatest {
        return Err(Stop::Unknown);
    }
    let least = best.iter().map(|(left, _)| left.len()).min();
    // Whether each of `some` is, but for its size, one of `ends`.
    let has_all = |ends: &[End], some: &[End], same_rest: Comparison| {
        let is_same = |a: &GameState, b: &GameState| {
            work.look_over(a);
            let sized = as_if_sized_like(b, a);
            lives(a) == lives(b)
                && same_objects(a, &sized, player)
                && due(a, player) == due(b, player)
                && same_rest(a, &sized, player)
        };
        (some.iter())
            .all(|(left, a)| (ends.iter()).any(|(other, b)| left == other && is_same(a, b)))
    };
    // CR 118.12a: a greater X may do more with its tax refused.
    if !unpaid.is_empty() {
        let refused = ends_when(greatest, true)?;
        for x in unpaid.iter() {
            if !has_all(&refused, &ends_when(*x, true)?, same_but_for_objects) {
                return Err(Stop::Unknown);
            }
        }
    }
    // A target chosen after X may be an opponent who survives it with less life the greater X is.
    let hurts = |left: &HashSet<TargetRef>, end: &GameState| {
        (zip(&state.players, &end.players))
            .any(|(was, is)| left.contains(&TargetRef::Player(is.id)) && is.life < was.life)
    };
    best.retain(|(left, end)| Some(left.len()) == least || hurts(left, end));
    // Which of two equally good targets the spell will take is chosen later.
    let keeps_all =
        |x: u32, same_rest: Comparison| has_all(&ends(x).unwrap_or_default(), &best, same_rest);
    let is_as_good = |x: u32| keeps_all(x, same_but_for_objects);
    let reaches = |ends: &[End]| {
        (ends.iter()).any(|(_, end)| reaches_others(state, &as_if_sized_like(end, state), player))
    };
    let exact = min..greatest.min(MOST_MATCHED);
    // An X that has to match something, such as a mana value, and matches nothing of an opponent's
    // may do so when it is smaller.
    let is_idle = least >= Some(standing(state, player).len());
    if is_idle && !reaches(&best) {
        let mut smaller = exact.clone().rev();
        if let Some(x) = smaller.find(|&x| ends(x).is_ok_and(|ends| reaches(&ends))) {
            return Err(Stop::Matches(x));
        }
    }
    // CR 601.2c: an X whose target has to match it has none at one less.
    if matches!(ends(greatest - 1), Ok(ends) if ends.is_empty()) {
        return Ok(greatest);
    }
    if !is_as_good(greatest - 1) {
        return Err(Stop::Unknown);
    }
    if is_idle {
        // An X that has to match something does nothing below it either.
        return Err(match exact.rev().find(|&x| !is_as_good(x)) {
            None if !unpaid.is_empty() => Stop::Unknown,
            None => Stop::Refused,
            Some(x) if (min..x).any(is_as_good) => Stop::Matches(x),
            Some(_) => Stop::Unknown,
        });
    }
    // The board alone tells which X is the least, and the rest of the game is asked only of that.
    let values: Vec<u32> = (min..greatest - 1).collect();
    let least = min + values.partition_point(|&x| !keeps_all(x, |_, _, _| true)) as u32;
    is_as_good(least).then_some(least).ok_or(Stop::Unknown)
}

/// The games that `x` at `player`'s X prompt can leave, one for each way of aiming it, and what is
/// [`standing`] in each; none when `x` can't be paid for. Several targets chosen after `x` are only
/// aimed at in one way, known to be the best when it leaves none of them.
fn ends_of(
    x: u32,
    state: &GameState,
    player: PlayerId,
    mut answers: Answers,
    work: &Work,
) -> Result<Vec<End>, Stop> {
    let (mut ends, mut is_known) = (Vec::new(), false);
    loop {
        let choose = GameAction::ChooseX { value: x };
        match finish(state, player, choose, &mut answers, work) {
            Ok(made) => {
                is_known |= !leaves_one_of_several(&made);
                ends.push((standing(&made.state, player), made.state));
            }
            Err(Stop::Refused) => {}
            Err(Stop::Short) => return Ok(Vec::new()),
            Err(stop) => return Err(stop),
        }
        if !answers.step() {
            is_known |= ends.is_empty();
            return is_known.then_some(ends).ok_or(Stop::Unknown);
        }
    }
}

/// Whether the play `made` could choose more than one target, and one it chose is still there.
fn leaves_one_of_several(made: &Played) -> bool {
    let targets = (made.actions.iter()).filter_map(|action| match action {
        GameAction::ChooseTarget { target } => Some(target.as_ref()),
        _ => None,
    });
    targets.clone().nth(1).is_some()
        && targets.flatten().any(|target| match target {
            TargetRef::Player(seat) => is_alive(&made.state, *seat),
            TargetRef::Object(id) => made.state.battlefield.contains(id),
        })
}

/// The permanents and players that oppose `player` and are left at `state`. A player at 0 life is,
/// when it can't lose by that (CR 101.2).
fn standing(state: &GameState, player: PlayerId) -> HashSet<TargetRef> {
    let opposes = |seat: PlayerId| is_opponent(state, player, seat);
    let players = state.players.iter().map(|seat| seat.id);
    (permanents(state).filter(|object| opposes(object.controller)))
        .map(|object| TargetRef::Object(object.id))
        .chain(
            (players.filter(|seat| opposes(*seat) && is_alive(state, *seat)))
                .map(TargetRef::Player),
        )
        .collect()
}
