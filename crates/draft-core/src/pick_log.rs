//! The pick log of a solo draft: what each booster offered the human and what
//! they took, recorded as the picks are made and read back once the draft is
//! over.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::types::{DraftCardInstance, DraftError, DraftPickRecord, DraftSession, DraftStatus};

/// One recorded pick step, with its cards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftPickLogEntry {
    /// Zero-based draft round.
    pub pack_number: u8,
    /// Zero-based pick step within the round.
    pub pick_number: u64,
    /// The booster as the seat saw it, in pack order.
    pub offered: Vec<DraftCardInstance>,
    pub picked_card_instance_ids: Vec<String>,
}

/// Record `picked` as `seat`'s answer to the booster in front of it. Called
/// with a validated selection, before any card leaves that booster.
///
/// Only a solo draft keeps a log: its one human is the session's only reader.
pub(crate) fn record_pick(session: &mut DraftSession, seat: u8, picked: &[String]) {
    if session.solo_seat() != Some(seat) {
        return;
    }
    let Some(offered) = session.head_pack(seat) else {
        return;
    };
    let offered_card_instance_ids = offered
        .0
        .iter()
        .map(|card| card.instance_id.clone())
        .collect();
    // A FIFO seat counts its own steps; a barrier pod steps together.
    let pick_number = session
        .fifo
        .as_ref()
        .and_then(|fifo| fifo.seats.get(usize::from(seat)))
        .map_or(u64::from(session.pick_number), |progress| {
            progress.round_completed_steps
        });
    session.pick_log.push(DraftPickRecord {
        pack_number: session.current_pack_number,
        pick_number,
        offered_card_instance_ids,
        picked_card_instance_ids: picked.to_vec(),
    });
}

/// The solo human's pick steps, in order.
///
/// CR 905.1c: "During the draft, a player can look only at cards in the booster
/// pack they are currently drafting from, cards they have already drafted", and
/// revealed or face-up cards. A log of earlier boosters is therefore refused
/// until the draft is over.
pub fn pick_log(session: &DraftSession) -> Result<Vec<DraftPickLogEntry>, DraftError> {
    match session.status {
        DraftStatus::Lobby | DraftStatus::Drafting | DraftStatus::Review | DraftStatus::Paused => {
            return Err(DraftError::InvalidTransition {
                from: session.status,
                action: "PickLog".to_string(),
            })
        }
        DraftStatus::Deckbuilding
        | DraftStatus::Pairing
        | DraftStatus::MatchInProgress
        | DraftStatus::RoundComplete
        | DraftStatus::Complete
        | DraftStatus::Abandoned => {}
    }
    // A FIFO session's catalog holds every dealt card; a barrier draft burns
    // none, so once it is over every card rests in a pool.
    let catalog = session
        .fifo
        .iter()
        .flat_map(|fifo| fifo.cards.values().map(|dealt| &dealt.card));
    let cards: HashMap<&str, &DraftCardInstance> = session
        .pools
        .iter()
        .flatten()
        .chain(catalog)
        .map(|card| (card.instance_id.as_str(), card))
        .collect();
    Ok(session
        .pick_log
        .iter()
        .map(|record| DraftPickLogEntry {
            pack_number: record.pack_number,
            pick_number: record.pick_number,
            offered: record
                .offered_card_instance_ids
                .iter()
                .filter_map(|id| cards.get(id.as_str()).map(|&card| card.clone()))
                .collect(),
            picked_card_instance_ids: record.picked_card_instance_ids.clone(),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack_source::FixturePackSource;
    use crate::pick_pass::legal_auto_selection;
    use crate::session::{apply, apply_at};
    use crate::types::*;
    use engine::types::card::DraftEffect;
    use engine::types::player::PlayerId;

    const CARDS_PER_PACK: u8 = 3;

    /// A two-seat, two-pack draft whose first `humans` seats are people.
    fn started(flow: DraftFlow, humans: u8) -> DraftSession {
        let config = DraftConfig {
            flow,
            selection_policy: DraftSelectionPolicy::default(),
            clock_policy: DraftClockPolicy::default(),
            source: DraftSource::single_set("TST".to_string()),
            set_code: "TST".to_string(),
            kind: DraftKind::Quick,
            pod_size: 2,
            cards_per_pack: CARDS_PER_PACK,
            pack_count: 2,
            min_deck_size: 40,
            addable_cards: DeckAddableCards::standard_basics(),
            rng_seed: 42,
            tournament_format: TournamentFormat::Swiss,
            pod_policy: PodPolicy::Competitive,
            spectator_visibility: SpectatorVisibility::default(),
        };
        let seats = (0..2)
            .map(|seat| match seat < humans {
                true => DraftSeat::Human {
                    player_id: PlayerId(seat),
                    display_name: format!("Player {seat}"),
                },
                false => DraftSeat::Bot {
                    name: format!("Bot {seat}"),
                },
            })
            .collect();
        let source = FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: CARDS_PER_PACK,
        };
        let code = "TEST-LOG".to_string();
        let mut session = match flow {
            DraftFlow::LegacyBarrier => DraftSession::new(config, seats, code),
            DraftFlow::FifoAsync => {
                DraftSession::new_fifo(config, seats, code, DraftSessionId("log".to_string()))
                    .unwrap()
            }
        };
        apply_at(&mut session, DraftAction::StartDraft, Some(&source), 1).unwrap();
        session
    }

    fn ids(pack: &DraftPack) -> Vec<String> {
        pack.0.iter().map(|card| card.instance_id.clone()).collect()
    }

    /// Draft every pick, the last card of each booster, returning what seat 0
    /// saw and took.
    fn draft_out(session: &mut DraftSession) -> Vec<(Vec<String>, String)> {
        let mut seen = Vec::new();
        while session.status == DraftStatus::Drafting {
            for seat in 0..2 {
                let Some(offered) = session.head_pack(seat).map(ids) else {
                    continue;
                };
                let Some(taken) = offered.last().cloned() else {
                    continue;
                };
                let action = match session.config.flow {
                    DraftFlow::LegacyBarrier => DraftAction::Pick {
                        seat,
                        card_instance_ids: vec![taken.clone()],
                    },
                    DraftFlow::FifoAsync => {
                        let Some(DraftAction::Select {
                            seat,
                            prompt_id,
                            burned_card_instance_ids,
                            effect_card_instance_ids,
                            ..
                        }) = legal_auto_selection(session, seat)
                        else {
                            continue;
                        };
                        DraftAction::Select {
                            seat,
                            prompt_id,
                            picked_card_instance_ids: vec![taken.clone()],
                            burned_card_instance_ids,
                            effect_card_instance_ids,
                        }
                    }
                };
                apply_at(session, action, None, 1).unwrap();
                if seat == 0 {
                    seen.push((offered, taken));
                }
            }
        }
        seen
    }

    #[test]
    fn a_solo_draft_logs_every_booster_its_human_saw_on_both_flows() {
        for flow in [DraftFlow::LegacyBarrier, DraftFlow::FifoAsync] {
            let mut session = started(flow, 1);
            let seen = draft_out(&mut session);
            assert_eq!(seen.len(), 6);

            // The log survives the save a resumed draft is read from.
            let saved = serde_json::to_string(&session).unwrap();
            let restored: DraftSession = serde_json::from_str(&saved).unwrap();
            restored.validate_persisted_snapshot().unwrap();
            let log = pick_log(&restored).unwrap();

            let logged: Vec<_> = log
                .iter()
                .map(|entry| {
                    let offered = entry
                        .offered
                        .iter()
                        .map(|card| card.instance_id.clone())
                        .collect();
                    assert_eq!(entry.picked_card_instance_ids.len(), 1);
                    (offered, entry.picked_card_instance_ids[0].clone())
                })
                .collect();
            assert_eq!(logged, seen, "{flow:?}");
            let steps: Vec<_> = log
                .iter()
                .map(|entry| (entry.pack_number, entry.pick_number))
                .collect();
            assert_eq!(steps, [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2)]);
        }
    }

    /// CR 905.1c: a player may not look back at a booster they passed while the
    /// draft goes on.
    #[test]
    fn the_log_is_refused_until_the_draft_is_over() {
        let mut session = started(DraftFlow::FifoAsync, 1);
        let action = legal_auto_selection(&session, 0).unwrap();
        apply_at(&mut session, action, None, 1).unwrap();
        assert_eq!(session.pick_log.len(), 1);
        assert!(matches!(
            pick_log(&session),
            Err(DraftError::InvalidTransition {
                from: DraftStatus::Drafting,
                ..
            })
        ));
    }

    #[test]
    fn a_pod_of_two_humans_keeps_no_log_and_its_snapshot_shape() {
        let mut session = started(DraftFlow::LegacyBarrier, 2);
        draft_out(&mut session);
        assert!(session.pick_log.is_empty());
        let snapshot = serde_json::to_value(&session).unwrap();
        assert!(snapshot.get("pick_log").is_none());
    }

    /// CR 905.2: both cards of a draft-effect pick are logged against the
    /// booster as it was before the effect card went back into it.
    #[test]
    fn a_draft_effect_pick_logs_both_cards() {
        let mut session = started(DraftFlow::LegacyBarrier, 1);
        let mut cogwork = session.pools[1]
            .first()
            .cloned()
            .unwrap_or_else(|| session.head_pack(1).unwrap().0[0].clone());
        cogwork.instance_id = "cogwork".to_string();
        cogwork.draft_effect = Some(DraftEffect::AdditionalPick);
        session.pools[0].push(cogwork);
        let offered = ids(session.head_pack(0).unwrap());
        let picked = vec![offered[2].clone(), offered[0].clone()];

        apply(
            &mut session,
            DraftAction::PickWithDraftEffect {
                seat: 0,
                effect_card_instance_id: "cogwork".to_string(),
                card_instance_ids: picked.clone(),
            },
            None,
        )
        .unwrap();

        assert_eq!(
            session.pick_log,
            [DraftPickRecord {
                pack_number: 0,
                pick_number: 0,
                offered_card_instance_ids: offered,
                picked_card_instance_ids: picked,
            }]
        );
    }
}
