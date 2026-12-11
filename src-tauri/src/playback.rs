use std::sync::Mutex;
use bayin_playback::QueueState;

#[derive(Default)]
pub struct PlaybackDomainState(pub Mutex<QueueState>);
