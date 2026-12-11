use bayin_playback::{next_index, Direction, PlayMode, PlaybackCommand, QueueState, SourceRef};
use serde::Deserialize;

#[derive(Deserialize)]
struct Fixture {
    navigation: Vec<Navigation>,
    command: serde_json::Value,
}

#[derive(Deserialize)]
struct Navigation {
    len: usize,
    current: usize,
    mode: PlayMode,
    direction: Direction,
    random: f64,
    expected: Option<usize>,
}

fn fixture() -> Fixture {
    serde_json::from_str(include_str!("contract.json")).unwrap()
}

#[test]
fn navigation_matches_shared_contract() {
    for case in fixture().navigation {
        assert_eq!(next_index(case.len, case.current, case.mode, case.direction, case.random), case.expected);
    }
}

#[test]
fn frontend_command_round_trips() {
    let fixture = fixture();
    let command: PlaybackCommand = serde_json::from_value(fixture.command.clone()).unwrap();
    assert_eq!(serde_json::to_value(&command).unwrap(), fixture.command);
    let PlaybackCommand::Restore { tracks, index, mode, position_secs } = command else { panic!("Wrong command") };
    assert_eq!(position_secs, 12.5);
    let mut queue = QueueState { mode, ..Default::default() };
    queue.replace(tracks.clone(), index);
    queue.append(tracks);
    assert_eq!(queue.tracks.len(), 1);
    assert!(matches!(queue.tracks[0].source, SourceRef::Stream { .. }));
    assert!(queue.remove(0));
    assert!(queue.advance(Direction::Next, 0.0).is_none());
}
