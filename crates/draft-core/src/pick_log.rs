//! The pick log of a local solo draft: what each booster offered the human and
//! what they took, recorded as the picks are made and read back once the draft
//! is over.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::types::{DraftCardInstance, DraftError, DraftPickRecord, DraftSession, DraftStatus};

/// Engine-authoritative selection status of one offered copy in a pick log entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PickLogCardSelection {
    Picked,
    Passed,
}

/// One card offered in a recorded pick step, paired with whether the seat took it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftPickLogCard {
    pub card: DraftCardInstance,
    pub selection: PickLogCardSelection,
}

/// One recorded pick step, with its offered cards and selection classifications.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftPickLogEntry {
    /// Zero-based draft round.
    pub pack_number: u8,
    /// Zero-based pick step within the round.
    pub pick_number: u64,
    /// The booster as the seat saw it, in pack order, each copy classified.
    pub offered: Vec<DraftPickLogCard>,
}

/// Record `picked` as `seat`'s answer to the booster in front of it. Called
/// with a validated selection, before any card leaves that booster.
///
/// Only an explicitly local solo draft keeps a log: a hosted pod started with
/// one human and bot fill still uploads snapshots across the P2P backup trust
/// boundary and must never record private pick history.
pub(crate) fn record_pick(session: &mut DraftSession, seat: u8, picked: &[String]) {
    if session.local_solo_seat() != Some(seat) {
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

/// The local solo human's pick steps, in order.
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
        .map(|record| {
            let picked_ids: HashSet<&str> = record
                .picked_card_instance_ids
                .iter()
                .map(String::as_str)
                .collect();
            DraftPickLogEntry {
                pack_number: record.pack_number,
                pick_number: record.pick_number,
                offered: record
                    .offered_card_instance_ids
                    .iter()
                    .filter_map(|id| {
                        cards.get(id.as_str()).map(|&card| DraftPickLogCard {
                            card: card.clone(),
                            selection: if picked_ids.contains(card.instance_id.as_str()) {
                                PickLogCardSelection::Picked
                            } else {
                                PickLogCardSelection::Passed
                            },
                        })
                    })
                    .collect(),
            }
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
    fn started_kind(kind: DraftKind, flow: DraftFlow, humans: u8, pod_size: u8) -> DraftSession {
        let cards_per_pack = if kind == DraftKind::CommanderDraft {
            4
        } else {
            CARDS_PER_PACK
        };
        let config = DraftConfig {
            flow,
            selection_policy: DraftSelectionPolicy::default(),
            clock_policy: DraftClockPolicy::default(),
            source: DraftSource::single_set("TST".to_string()),
            set_code: "TST".to_string(),
            kind,
            pod_size,
            cards_per_pack,
            pack_count: 2,
            min_deck_size: kind.procedure().min_deck_size,
            addable_cards: DeckAddableCards::standard_basics(),
            rng_seed: 42,
            tournament_format: TournamentFormat::Swiss,
            pod_policy: PodPolicy::Competitive,
            spectator_visibility: SpectatorVisibility::default(),
        };
        let seats = (0..pod_size)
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
            cards_per_pack,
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

    fn started(flow: DraftFlow, humans: u8) -> DraftSession {
        started_kind(DraftKind::Quick, flow, humans, 2)
    }

    fn ids(pack: &DraftPack) -> Vec<String> {
        pack.0.iter().map(|card| card.instance_id.clone()).collect()
    }

    /// Draft every pick, the last card(s) of each booster, returning what seat 0
    /// saw and took.
    fn draft_out(session: &mut DraftSession) -> Vec<(Vec<String>, Vec<String>)> {
        let mut seen = Vec::new();
        let pod_size = session.seats.len() as u8;
        let pick_count = usize::from(session.kind.procedure().cards_per_pick);
        while session.status == DraftStatus::Drafting {
            for seat in 0..pod_size {
                if session.config.flow == DraftFlow::LegacyBarrier
                    && session.seats_picked_this_round.get(seat)
                {
                    continue;
                }
                let Some(offered) = session.head_pack(seat).map(ids) else {
                    continue;
                };
                let take = pick_count.min(offered.len());
                if take == 0 {
                    continue;
                }
                let taken: Vec<String> = offered[offered.len() - take..].to_vec();
                let action = match session.config.flow {
                    DraftFlow::LegacyBarrier => DraftAction::Pick {
                        seat,
                        card_instance_ids: taken.clone(),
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
                            picked_card_instance_ids: taken.clone(),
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
                        .map(|item| item.card.instance_id.clone())
                        .collect();
                    let picked: Vec<String> = entry
                        .offered
                        .iter()
                        .filter(|item| item.selection == PickLogCardSelection::Picked)
                        .map(|item| item.card.instance_id.clone())
                        .collect();
                    assert_eq!(picked.len(), 1);
                    (offered, picked)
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

    /// A hosted pod started with one human and bot fill is NOT a local solo
    /// draft and must never record or serialize `pick_log`.
    #[test]
    fn hosted_pods_with_one_human_and_bot_fill_never_record_a_pick_log() {
        for (kind, pod_size) in [
            (DraftKind::Premier, 2),
            (DraftKind::Traditional, 2),
            (DraftKind::CommanderDraft, 3),
        ] {
            let mut session = started_kind(kind, DraftFlow::LegacyBarrier, 1, pod_size);
            draft_out(&mut session);
            assert!(
                session.pick_log.is_empty(),
                "{kind:?} with 1 human + bots must not record pick_log"
            );
            let snapshot = serde_json::to_value(&session).unwrap();
            assert!(
                snapshot.get("pick_log").is_none(),
                "{kind:?} snapshot must omit pick_log"
            );
        }
    }

    /// CR 905.2: both cards of a draft-effect pick are logged against the
    /// booster as it was before the effect card went back into it, and the
    /// projection classifies each copy individually (including duplicate names).
    #[test]
    fn a_draft_effect_pick_logs_both_cards_and_classifies_duplicate_names() {
        let mut session = started(DraftFlow::LegacyBarrier, 1);
        let pack = session.current_pack[0].as_mut().unwrap();
        pack.0[0].name = "Grizzly Bears".to_string();
        pack.0[1].name = "Grizzly Bears".to_string();
        pack.0[2].name = "Lightning Bolt".to_string();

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
                offered_card_instance_ids: offered.clone(),
                picked_card_instance_ids: picked,
            }]
        );

        draft_out(&mut session);
        let log = pick_log(&session).unwrap();
        let classifications: Vec<_> = log[0]
            .offered
            .iter()
            .map(|item| {
                (
                    item.card.instance_id.as_str(),
                    item.card.name.as_str(),
                    item.selection,
                )
            })
            .collect();
        assert_eq!(
            classifications,
            [
                (
                    offered[0].as_str(),
                    "Grizzly Bears",
                    PickLogCardSelection::Picked
                ),
                (
                    offered[1].as_str(),
                    "Grizzly Bears",
                    PickLogCardSelection::Passed
                ),
                (
                    offered[2].as_str(),
                    "Lightning Bolt",
                    PickLogCardSelection::Picked
                ),
            ]
        );
    }
}
