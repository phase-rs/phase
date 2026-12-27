//! CR 601.2b + CR 601.2g + CR 733.1: the X ranges a search of the mana window has already
//! found. A cancelled activation leaves the game as it was, so announcing it again asks the
//! same question, and the answer is reused instead of searching once more.
//!
//! An answer is kept with the board it was found on and is reused only on a board that
//! serializes alike (`engine_casting::boards_differ_only_in_records`), so any change to the
//! game, the announced ability or its cost is a miss.

use super::engine_casting::boards_differ_only_in_records;
use crate::types::game_state::GameState;
use crate::types::player::PlayerId;
use std::sync::Arc;

/// How many answers a game keeps, so that switching between a few abilities doesn't repeat
/// their searches.
const KEPT_ANSWERS: usize = 8;

/// What a search was asked, besides the board with its pending activation.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ExileWindowQuestion {
    pub(super) player: PlayerId,
    pub(super) mana_max: u32,
    /// The range the graveyard and the mana allow separately.
    pub(super) separately: (u32, u32),
}

struct ExileWindowAnswer {
    /// The board of the search, without a memo of its own.
    board: GameState,
    question: ExileWindowQuestion,
    range: (u32, u32),
}

/// An optimization only: never serialized or compared. Copies of a game share the answers,
/// which never change and are checked against the board that asks.
#[derive(Clone, Default)]
pub(crate) struct ExileWindowMemo(Option<Arc<Vec<Arc<ExileWindowAnswer>>>>);

impl std::fmt::Debug for ExileWindowMemo {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_tuple("ExileWindowMemo").finish()
    }
}

impl ExileWindowMemo {
    pub(super) fn recall(
        &self,
        state: &GameState,
        question: ExileWindowQuestion,
    ) -> Option<(u32, u32)> {
        self.0
            .iter()
            .flat_map(|answers| answers.iter().rev())
            .find(|answer| {
                answer.question == question
                    && answer.board.pending_cast == state.pending_cast
                    && boards_differ_only_in_records(&answer.board, state)
            })
            .map(|answer| answer.range)
    }

    /// This memo with the answer found on `state`, in place of the oldest one if it is full.
    pub(super) fn with_answer(
        &self,
        state: &GameState,
        question: ExileWindowQuestion,
        range: (u32, u32),
    ) -> Self {
        crate::game::perf_counters::record_state_clone_for_legality();
        let mut board = state.clone();
        board.exile_window_memo = Self::default();
        let kept = self.0.iter().flat_map(|answers| answers.iter());
        let surplus = (kept.clone().count() + 1).saturating_sub(KEPT_ANSWERS);
        let mut answers: Vec<_> = kept.skip(surplus).cloned().collect();
        answers.push(Arc::new(ExileWindowAnswer {
            board,
            question,
            range,
        }));
        Self(Some(Arc::new(answers)))
    }
}
