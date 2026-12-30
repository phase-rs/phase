use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use engine::types::player::PlayerId;

pub struct DisconnectInfo {
    pub player_id: PlayerId,
    pub disconnect_time: Instant,
    pub game_code: String,
    pub grace_period: Duration,
    /// Whether the transition a lapse triggers has already run for it.
    pub settlement: LapseSettlement,
    pub origin: AbsenceOrigin,
}

/// How a seat came to be timed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbsenceOrigin {
    /// The player was at the table and left: the others are told they wait.
    Left,
    /// Timed since the game was created or restored, without having attached.
    NeverAttached,
}

/// Whether a lapsed record still owes its transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LapseSettlement {
    /// No transition has acted on this record yet: an expired one is reported.
    Owed,
    /// Its transition ran: the record keeps its verdict and is not reported again.
    Settled,
}

/// When a seat was left, and when its reconnect grace runs out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeatAbsence {
    pub left_at: Instant,
    pub lapses_at: Instant,
}

impl SeatAbsence {
    /// Full games wait briefly for a timely return to reach the session lock.
    /// Admission and the advertised countdown still use `lapses_at`.
    pub fn full_expiry_is_due(self, now: Instant) -> bool {
        now >= self.lapses_at + FULL_EXPIRY_MARGIN
    }
}

/// The whole seconds a countdown of `remaining` shows, rounded up.
pub fn grace_seconds_left(remaining: Duration) -> u32 {
    remaining
        .as_secs()
        .saturating_add(u64::from(remaining.subsec_nanos() != 0))
        .min(u64::from(u32::MAX)) as u32
}

pub struct ReconnectManager {
    pub grace_period: Duration,
    disconnected: HashMap<String, DisconnectInfo>,
}

#[derive(Debug)]
pub enum ReconnectResult {
    Ok { game_code: String },
    Expired,
    NotFound,
}

impl ReconnectManager {
    pub fn new(grace_period: Duration) -> Self {
        Self {
            grace_period,
            disconnected: HashMap::new(),
        }
    }

    /// Record a player disconnect for potential reconnection.
    ///
    /// `disconnected_at` is transport detection time, which may precede
    /// bookkeeping while the game's executor is busy.
    pub fn record_disconnect(
        &mut self,
        game_code: &str,
        player: PlayerId,
        grace: Duration,
        disconnected_at: Instant,
    ) {
        self.record(
            game_code,
            player,
            grace,
            disconnected_at,
            AbsenceOrigin::Left,
        );
    }

    /// Time a seat that has not attached to its game yet. It lapses like any
    /// other, but the table is not told to wait for it.
    pub fn record_unattached(
        &mut self,
        game_code: &str,
        player: PlayerId,
        grace: Duration,
        at: Instant,
    ) {
        self.record(game_code, player, grace, at, AbsenceOrigin::NeverAttached);
    }

    fn record(
        &mut self,
        game_code: &str,
        player: PlayerId,
        grace: Duration,
        at: Instant,
        origin: AbsenceOrigin,
    ) {
        let key = format!("{}:{}", game_code, player.0);
        self.disconnected.insert(
            key,
            DisconnectInfo {
                player_id: player,
                disconnect_time: at,
                game_code: game_code.to_string(),
                grace_period: grace,
                settlement: LapseSettlement::Owed,
                origin,
            },
        );
    }

    /// Attempt to reconnect a player using their token.
    /// The player_token is used to look up the game_code externally;
    /// Admission uses server-observed ingress time, not time spent waiting for
    /// the game's executor after the reconnect arrived.
    pub fn attempt_reconnect(
        &mut self,
        game_code: &str,
        player: PlayerId,
        received_at: Instant,
    ) -> ReconnectResult {
        // Only a successful reconnect consumes the record. An expired one must
        // leave it in place: `check_expired` is what turns it into a forfeit,
        // and removing it here both skipped that forfeit and downgraded every
        // retry to `NotFound` — which callers treat as "was never disconnected,
        // allow the reconnect anyway", re-seating a player who had already
        // timed out.
        let verdict = self.reconnect_verdict(game_code, player, received_at);
        if let ReconnectResult::Ok { .. } = verdict {
            self.disconnected
                .remove(&format!("{}:{}", game_code, player.0));
        }
        verdict
    }

    /// What [`Self::attempt_reconnect`] would answer at `received_at`, without
    /// consuming the record: the one predicate both share, so a caller that
    /// must refuse before it changes anything can ask first and consume only
    /// once its own change has landed.
    pub fn reconnect_verdict(
        &self,
        game_code: &str,
        player: PlayerId,
        received_at: Instant,
    ) -> ReconnectResult {
        let key = format!("{}:{}", game_code, player.0);
        match self.disconnected.get(&key) {
            Some(info)
                if received_at.saturating_duration_since(info.disconnect_time)
                    > info.grace_period =>
            {
                ReconnectResult::Expired
            }
            Some(info) => ReconnectResult::Ok {
                game_code: info.game_code.clone(),
            },
            None => ReconnectResult::NotFound,
        }
    }

    /// Return the distinct game codes with expired grace periods (for forfeit
    /// processing), in the order they were observed.
    ///
    /// **Reporting is not consuming.** The forfeit sweep declines to act on a
    /// game whose session is contended, so erasing the record here made that
    /// decline permanent: the one tick that mattered found the seat, skipped
    /// it, and nothing ever re-recorded it — `record_disconnect` fires on a
    /// socket close and the player is already gone. A record is consumed when
    /// its game leaves the registry ([`crate::session::SessionManager::remove_game`]
    /// erases it), or by the sweep once it has established there is nothing
    /// left to forfeit. Until then the same code is reported on the next tick,
    /// which is the retry the sweep's cadence already assumes.
    ///
    /// Entries are keyed per `(game, seat)`, so a game whose seats lapse
    /// together produces one element each. Callers treat a code as "one game to
    /// tear down" — emitting it twice sends the terminal `GameOver` to every
    /// player once per lapsed seat and repeats the session delete. Forfeit is a
    /// per-game event, so collapse here rather than at each call site.
    pub fn check_expired(&self) -> Vec<String> {
        let mut expired = Vec::new();
        let mut expired_game_codes = HashSet::new();
        for info in self.disconnected.values() {
            if info.disconnect_time.elapsed() > info.grace_period
                && expired_game_codes.insert(info.game_code.as_str())
            {
                expired.push(info.game_code.clone());
            }
        }
        expired
    }

    /// Every seat whose record has lapsed by `as_of` and still owes its
    /// transition, per seat (for per-seat handling like draft auto-pick).
    ///
    /// **Reporting is not consuming**, as with [`Self::check_expired`]: a
    /// record is erased by [`Self::consume`] once the transition that acts on
    /// it has committed, or once the caller has established there is none, and
    /// marked by [`Self::settle`] when its transition ran but its verdict must
    /// stand. Until then the same seat is reported on the next sweep, with its
    /// original deadline.
    ///
    /// `as_of` is captured before joining the draft lock queue, so waiting for
    /// that lock cannot move an earlier sweep past a timely reconnect.
    pub fn expired_players(&self, as_of: Instant) -> Vec<(String, PlayerId)> {
        self.disconnected
            .values()
            .filter(|info| {
                info.settlement == LapseSettlement::Owed
                    && as_of.saturating_duration_since(info.disconnect_time) > info.grace_period
            })
            .map(|info| (info.game_code.clone(), info.player_id))
            .collect()
    }

    /// Start one seat's grace over from `at`; a seat without a record stays
    /// without one.
    pub fn restart_grace(&mut self, game_code: &str, player: PlayerId, at: Instant) {
        if let Some(info) = self
            .disconnected
            .get_mut(&format!("{}:{}", game_code, player.0))
        {
            info.disconnect_time = at;
        }
    }

    /// Every seat with a disconnect record.
    pub fn absent_seats(&self) -> Vec<(String, PlayerId)> {
        self.disconnected
            .values()
            .map(|info| (info.game_code.clone(), info.player_id))
            .collect()
    }

    /// Where one seat's record stands, or `None` without one.
    pub fn settlement(&self, game_code: &str, player: PlayerId) -> Option<LapseSettlement> {
        self.disconnected
            .get(&format!("{}:{}", game_code, player.0))
            .map(|info| info.settlement)
    }

    /// Have a settled record owe its transition again; its deadline stands.
    /// The table waits for the seat from now on, also when it has not attached
    /// since a restart.
    pub fn reopen(&mut self, game_code: &str, player: PlayerId) {
        if let Some(info) = self
            .disconnected
            .get_mut(&format!("{}:{}", game_code, player.0))
        {
            info.settlement = LapseSettlement::Owed;
            info.origin = AbsenceOrigin::Left;
        }
    }

    /// Erase one seat's record.
    pub fn consume(&mut self, game_code: &str, player: PlayerId) {
        self.disconnected
            .remove(&format!("{}:{}", game_code, player.0));
    }

    /// Mark one seat's record as acted on: its verdict is unchanged, and
    /// [`Self::expired_players`] no longer reports it.
    pub fn settle(&mut self, game_code: &str, player: PlayerId) {
        if let Some(info) = self
            .disconnected
            .get_mut(&format!("{}:{}", game_code, player.0))
        {
            info.settlement = LapseSettlement::Settled;
        }
    }

    /// `player`'s current absence, or `None` when the seat has no disconnect
    /// record.
    pub fn absence(&self, game_code: &str, player: PlayerId) -> Option<SeatAbsence> {
        let key = format!("{}:{}", game_code, player.0);
        self.disconnected.get(&key).map(|info| SeatAbsence {
            left_at: info.disconnect_time,
            lapses_at: info.disconnect_time + info.grace_period,
        })
    }

    /// The reconnect deadline of a seat that left. Keep reporting it after
    /// grace runs out so the table can show zero until the absence is resolved.
    pub fn awaited_until(&self, game_code: &str, player: PlayerId) -> Option<Instant> {
        let key = format!("{}:{}", game_code, player.0);
        let info = self.disconnected.get(&key)?;
        if info.origin == AbsenceOrigin::NeverAttached {
            return None;
        }
        Some(info.disconnect_time + info.grace_period)
    }

    pub fn is_disconnected(&self, game_code: &str, player: PlayerId) -> bool {
        let key = format!("{}:{}", game_code, player.0);
        self.disconnected.contains_key(&key)
    }

    /// Move one game's records to the seats its players hold after a seat edit.
    /// Each keeps its deadline and settlement; one whose seat `seat_after`
    /// answers with `None` is erased with the seat it was about.
    pub fn reseat_game(
        &mut self,
        game_code: &str,
        seat_after: impl Fn(PlayerId) -> Option<PlayerId>,
    ) {
        // Rebuilt from an empty map, so a record cannot overwrite one that has
        // yet to move out of its way.
        for (key, mut info) in std::mem::take(&mut self.disconnected) {
            if info.game_code != game_code {
                self.disconnected.insert(key, info);
            } else if let Some(seat) = seat_after(info.player_id) {
                info.player_id = seat;
                self.disconnected
                    .insert(format!("{}:{}", game_code, seat.0), info);
            }
        }
    }

    /// Erase every disconnect record belonging to one game. `disconnected` is
    /// keyed per `(game, seat)`, so a game has one entry per lapsed seat and no
    /// keyed `remove` can reach them; the entries carry their own `game_code`,
    /// and `retain` over a `DisconnectInfo` field is the shape `check_expired`
    /// already uses.
    pub fn remove_game(&mut self, game_code: &str) {
        self.disconnected
            .retain(|_, info| info.game_code != game_code);
    }
}

/// Extra time for the Full expiry sweep, not extra reconnect grace.
pub const FULL_EXPIRY_MARGIN: Duration = Duration::from_secs(5);

impl Default for ReconnectManager {
    fn default() -> Self {
        Self::new(Duration::from_secs(120))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_bookkeeping_does_not_restart_the_reconnect_grace() {
        let mut manager = ReconnectManager::default();
        manager.record_disconnect(
            "GAME01",
            PlayerId(0),
            Duration::from_secs(5),
            Instant::now() - Duration::from_secs(10),
        );
        assert!(matches!(
            manager.attempt_reconnect("GAME01", PlayerId(0), Instant::now()),
            ReconnectResult::Expired
        ));
        assert_eq!(manager.check_expired(), vec!["GAME01".to_string()]);
        assert!(manager.is_disconnected("GAME01", PlayerId(0)));
    }

    #[test]
    fn a_timely_reconnect_is_not_charged_for_executor_wait() {
        let mut manager = ReconnectManager::default();
        let disconnected_at = Instant::now() - Duration::from_secs(10);
        let grace = Duration::from_secs(5);
        manager.record_disconnect("GAME01", PlayerId(0), grace, disconnected_at);
        assert!(matches!(
            manager.attempt_reconnect("GAME01", PlayerId(0), disconnected_at + grace),
            ReconnectResult::Ok { .. }
        ));
        assert!(!manager.is_disconnected("GAME01", PlayerId(0)));
    }

    #[test]
    fn a_queued_expiry_sweep_uses_its_observation_time() {
        let mut manager = ReconnectManager::default();
        let disconnected_at = Instant::now() - Duration::from_secs(10);
        manager.record_disconnect(
            "DRAFT1",
            PlayerId(0),
            Duration::from_secs(5),
            disconnected_at,
        );
        assert!(manager
            .expired_players(disconnected_at + Duration::from_secs(4))
            .is_empty());
        assert!(matches!(
            manager.attempt_reconnect(
                "DRAFT1",
                PlayerId(0),
                disconnected_at + Duration::from_secs(5),
            ),
            ReconnectResult::Ok { .. }
        ));
        assert!(manager.expired_players(Instant::now()).is_empty());
    }

    #[test]
    fn a_seat_edit_moves_one_games_records_with_their_deadlines() {
        let grace = Duration::from_secs(120);
        let mut manager = ReconnectManager::new(grace);
        let left_at = Instant::now();
        let moments = [1, 2, 3].map(|seconds| left_at + Duration::from_secs(seconds));
        for (seat, at) in (1..=3).zip(moments) {
            manager.record_disconnect("GAME01", PlayerId(seat), grace, at);
        }
        manager.settle("GAME01", PlayerId(3));
        manager.record_disconnect("GAME02", PlayerId(2), grace, left_at);

        manager.reseat_game("GAME01", |seat| match seat.0 {
            2 => Some(PlayerId(1)),
            3 => Some(PlayerId(2)),
            _ => None,
        });

        let left = |game, seat| {
            manager
                .absence(game, PlayerId(seat))
                .map(|away| away.left_at)
        };
        assert_eq!(
            [1, 2, 3].map(|seat| left("GAME01", seat)),
            [Some(moments[1]), Some(moments[2]), None]
        );
        assert_eq!(
            manager.settlement("GAME01", PlayerId(1)),
            Some(LapseSettlement::Owed)
        );
        assert_eq!(
            manager.settlement("GAME01", PlayerId(2)),
            Some(LapseSettlement::Settled)
        );
        assert_eq!(left("GAME02", 2), Some(left_at));
        let just_after_the_first = moments[1] + grace + Duration::from_nanos(1);
        assert!(manager
            .expired_players(just_after_the_first)
            .contains(&("GAME01".to_string(), PlayerId(1))));
    }

    #[test]
    fn a_seat_that_never_attached_lapses_but_is_not_awaited() {
        let grace = Duration::from_secs(120);
        let at = Instant::now();
        let mut manager = ReconnectManager::new(grace);
        manager.record_unattached("GAME01", PlayerId(2), grace, at);
        assert_eq!(manager.awaited_until("GAME01", PlayerId(2)), None);

        manager.reseat_game("GAME01", |seat| Some(PlayerId(seat.0 - 1)));
        assert_eq!(manager.awaited_until("GAME01", PlayerId(1)), None);
        assert_eq!(
            manager.expired_players(at + grace + Duration::from_nanos(1)),
            [("GAME01".to_string(), PlayerId(1))]
        );

        manager.reopen("GAME01", PlayerId(1));
        assert_eq!(
            manager.awaited_until("GAME01", PlayerId(1)),
            Some(at + grace),
            "a seat a takeback brought back is awaited"
        );
    }

    #[test]
    fn reconnect_within_grace_period_succeeds() {
        let mut mgr = ReconnectManager::new(Duration::from_secs(120));
        mgr.record_disconnect(
            "GAME01",
            PlayerId(0),
            Duration::from_secs(120),
            std::time::Instant::now(),
        );

        // Immediately reconnect (within grace period)
        let result = mgr.attempt_reconnect("GAME01", PlayerId(0), std::time::Instant::now());
        match result {
            ReconnectResult::Ok { game_code } => assert_eq!(game_code, "GAME01"),
            _ => panic!("expected Ok, got {:?}", result),
        }
    }

    #[test]
    fn reconnect_after_expiry_fails() {
        let mut mgr = ReconnectManager::new(Duration::from_millis(0));
        mgr.record_disconnect(
            "GAME01",
            PlayerId(0),
            Duration::from_millis(0),
            std::time::Instant::now(),
        );

        // Grace period is 0ms, so it's already expired
        std::thread::sleep(Duration::from_millis(1));
        let result = mgr.attempt_reconnect("GAME01", PlayerId(0), std::time::Instant::now());
        match result {
            ReconnectResult::Expired => {}
            _ => panic!("expected Expired, got {:?}", result),
        }
    }

    #[test]
    fn expired_attempt_does_not_consume_the_forfeit_record() {
        let mut mgr = ReconnectManager::new(Duration::from_millis(0));
        mgr.record_disconnect(
            "GAME01",
            PlayerId(0),
            Duration::from_millis(0),
            std::time::Instant::now(),
        );
        std::thread::sleep(Duration::from_millis(1));

        // A late reconnect must not clear the record the forfeit sweep needs.
        assert!(matches!(
            mgr.attempt_reconnect("GAME01", PlayerId(0), Instant::now()),
            ReconnectResult::Expired
        ));

        // Retrying must stay Expired, not fall through to the permissive
        // NotFound branch that lets the caller re-seat the player.
        assert!(matches!(
            mgr.attempt_reconnect("GAME01", PlayerId(0), Instant::now()),
            ReconnectResult::Expired
        ));

        assert!(mgr.is_disconnected("GAME01", PlayerId(0)));
        assert_eq!(mgr.check_expired(), vec!["GAME01".to_string()]);
    }

    #[test]
    fn reconnect_unknown_game_returns_not_found() {
        let mut mgr = ReconnectManager::default();
        let result = mgr.attempt_reconnect("NOPE", PlayerId(0), std::time::Instant::now());
        match result {
            ReconnectResult::NotFound => {}
            _ => panic!("expected NotFound"),
        }
    }

    #[test]
    fn check_expired_returns_expired_games() {
        let mut mgr = ReconnectManager::new(Duration::from_millis(0));
        mgr.record_disconnect(
            "GAME01",
            PlayerId(0),
            Duration::from_millis(0),
            std::time::Instant::now(),
        );
        mgr.record_disconnect(
            "GAME02",
            PlayerId(1),
            Duration::from_millis(0),
            std::time::Instant::now(),
        );
        std::thread::sleep(Duration::from_millis(1));

        let expired = mgr.check_expired();
        assert_eq!(expired.len(), 2);
        assert!(expired.iter().any(|i| i == "GAME01"));
        assert!(expired.iter().any(|i| i == "GAME02"));
    }

    #[test]
    fn check_expired_reports_a_multi_seat_game_once() {
        // Records are keyed per (game, seat), so a pod whose seats lapse
        // together yielded the same code once per seat. The forfeit sweep
        // treats each element as a whole game to tear down, so duplicates sent
        // GameOver to every player once per lapsed seat and repeated the
        // session delete.
        let mut mgr = ReconnectManager::new(Duration::from_millis(0));
        for seat in 0..3 {
            mgr.record_disconnect(
                "GAME01",
                PlayerId(seat),
                Duration::from_millis(0),
                std::time::Instant::now(),
            );
        }
        mgr.record_disconnect(
            "GAME02",
            PlayerId(0),
            Duration::from_millis(0),
            std::time::Instant::now(),
        );
        std::thread::sleep(Duration::from_millis(2));

        let expired = mgr.check_expired();

        assert_eq!(expired.len(), 2, "one entry per game, got {expired:?}");
        assert!(expired.iter().any(|i| i == "GAME01"));
        assert!(expired.iter().any(|i| i == "GAME02"));
        // Collapsing the report must not collapse the records: the unreported
        // seats are what a later tick re-reports if this one cannot act.
        assert!(mgr.is_disconnected("GAME01", PlayerId(1)));
    }

    #[test]
    fn reporting_an_expired_game_does_not_consume_its_records() {
        // The sweep declines a game whose session is contended. Consuming the
        // record on report stranded that game forever: no later tick saw it
        // and nothing re-records a player who is already gone.
        let mut mgr = ReconnectManager::new(Duration::from_millis(0));
        mgr.record_disconnect(
            "GAME01",
            PlayerId(0),
            Duration::from_millis(0),
            std::time::Instant::now(),
        );
        std::thread::sleep(Duration::from_millis(1));

        assert_eq!(mgr.check_expired(), vec!["GAME01".to_string()]);
        assert_eq!(
            mgr.check_expired(),
            vec!["GAME01".to_string()],
            "a tick that did not act must leave the game for the next one"
        );

        // Consumption is the game leaving the registry, which erases by code.
        mgr.remove_game("GAME01");
        assert!(mgr.check_expired().is_empty());
    }

    #[test]
    fn expired_players_reports_without_consuming_and_settled_lapses_keep_their_verdict() {
        // Per seat: draft auto-pick acts on each seat individually.
        let mut mgr = ReconnectManager::new(Duration::from_millis(0));
        for seat in 0..3 {
            mgr.record_disconnect(
                "DRAFT1",
                PlayerId(seat),
                Duration::from_millis(0),
                std::time::Instant::now(),
            );
        }
        std::thread::sleep(Duration::from_millis(2));
        let as_of = Instant::now();
        let sorted = |mut seats: Vec<(String, PlayerId)>| {
            seats.sort_by_key(|(_, player)| player.0);
            seats
        };

        // Reporting twice reports the same seats: nothing was consumed.
        let expired = sorted(mgr.expired_players(as_of));
        assert_eq!(expired.len(), 3, "got {expired:?}");
        assert_eq!(sorted(mgr.expired_players(as_of)), expired);

        // A settled record is no longer reported and keeps its verdict.
        mgr.settle("DRAFT1", PlayerId(1));
        assert_eq!(
            sorted(mgr.expired_players(as_of)),
            vec![
                ("DRAFT1".to_string(), PlayerId(0)),
                ("DRAFT1".to_string(), PlayerId(2)),
            ]
        );
        assert!(matches!(
            mgr.reconnect_verdict("DRAFT1", PlayerId(1), as_of),
            ReconnectResult::Expired
        ));
        assert!(mgr.is_disconnected("DRAFT1", PlayerId(1)));

        // Consuming erases the record.
        mgr.consume("DRAFT1", PlayerId(0));
        assert!(!mgr.is_disconnected("DRAFT1", PlayerId(0)));
        assert!(matches!(
            mgr.reconnect_verdict("DRAFT1", PlayerId(0), as_of),
            ReconnectResult::NotFound
        ));
        assert_eq!(
            mgr.expired_players(as_of),
            vec![("DRAFT1".to_string(), PlayerId(2))]
        );

        // The game-level report is unchanged by settling: it still names the game.
        assert_eq!(mgr.check_expired(), vec!["DRAFT1".to_string()]);
    }

    #[test]
    fn check_expired_retains_non_expired() {
        let mut mgr = ReconnectManager::new(Duration::from_secs(120));
        mgr.record_disconnect(
            "GAME01",
            PlayerId(0),
            Duration::from_secs(120),
            std::time::Instant::now(),
        );

        let expired = mgr.check_expired();
        assert!(expired.is_empty());
        assert!(mgr.is_disconnected("GAME01", PlayerId(0)));
    }

    #[test]
    fn per_disconnect_grace_periods_are_independent() {
        let mut mgr = ReconnectManager::new(Duration::from_secs(120));
        // Short grace for one disconnect, long for another
        mgr.record_disconnect(
            "DRAFT01",
            PlayerId(0),
            Duration::from_millis(0),
            std::time::Instant::now(),
        );
        mgr.record_disconnect(
            "DRAFT01",
            PlayerId(1),
            Duration::from_secs(120),
            std::time::Instant::now(),
        );
        std::thread::sleep(Duration::from_millis(1));

        // Seat 0's short grace expired
        let result = mgr.attempt_reconnect("DRAFT01", PlayerId(0), std::time::Instant::now());
        assert!(matches!(result, ReconnectResult::Expired));

        // Seat 1's long grace still active
        let result = mgr.attempt_reconnect("DRAFT01", PlayerId(1), std::time::Instant::now());
        assert!(matches!(result, ReconnectResult::Ok { .. }));
    }

    #[test]
    fn a_verdict_consumes_nothing() {
        let mut mgr = ReconnectManager::new(Duration::from_secs(60));
        let disconnected_at = Instant::now();
        mgr.record_disconnect("GAME01", PlayerId(1), mgr.grace_period, disconnected_at);
        let within = disconnected_at + Duration::from_secs(1);

        assert!(matches!(
            mgr.reconnect_verdict("GAME01", PlayerId(1), within),
            ReconnectResult::Ok { .. }
        ));
        assert!(mgr.is_disconnected("GAME01", PlayerId(1)));
        assert!(matches!(
            mgr.attempt_reconnect("GAME01", PlayerId(1), within),
            ReconnectResult::Ok { .. }
        ));
        assert!(!mgr.is_disconnected("GAME01", PlayerId(1)));

        // An expired record: both answer `Expired`, and the record stays.
        mgr.record_disconnect("GAME01", PlayerId(2), Duration::ZERO, disconnected_at);
        let after = disconnected_at + Duration::from_millis(1);
        assert!(matches!(
            mgr.reconnect_verdict("GAME01", PlayerId(2), after),
            ReconnectResult::Expired
        ));
        assert!(matches!(
            mgr.attempt_reconnect("GAME01", PlayerId(2), after),
            ReconnectResult::Expired
        ));
        assert!(mgr.is_disconnected("GAME01", PlayerId(2)));

        // No record: both answer `NotFound`.
        assert!(matches!(
            mgr.reconnect_verdict("GAME01", PlayerId(3), after),
            ReconnectResult::NotFound
        ));
        assert!(matches!(
            mgr.attempt_reconnect("GAME01", PlayerId(3), after),
            ReconnectResult::NotFound
        ));
    }
}
