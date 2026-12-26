// Pass priority and empty combat declarations across turns at any seat count.
fn advance(runner: &mut GameRunner, player: PlayerId, phase: Phase) {
    for _ in 0..160 {
        if runner.state().active_player == player && runner.state().phase == phase {
            return;
        }
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().unwrap();
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).unwrap();
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).unwrap();
            }
            ref prompt => panic!("unexpected prompt {prompt:?}"),
        }
    }
    panic!("did not reach {player:?}'s {phase:?}");
}
