use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlayMode {
    Sequence,
    RepeatOne,
    Shuffle,
}

impl Default for PlayMode {
    fn default() -> Self {
        Self::Sequence
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum SourceRef {
    LocalFile { path: String },
    Stream { server_id: String, song_id: String },
    Http { url: String },
    GrantedFile { uri: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: f64,
    pub source: SourceRef,
    pub artwork_ref: Option<String>,
    /// For streaming sources, pass a directly fetchable artwork URL (may include auth query params).
    pub artwork_url: Option<String>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueState {
    pub tracks: Vec<Track>,
    pub index: usize,
    pub mode: PlayMode,
    pub revision: u64,
    pub session_id: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum PlaybackCommand {
    Restore { tracks: Vec<Track>, index: usize, mode: PlayMode, position_secs: f64 },
    PlayQueue { tracks: Vec<Track>, index: usize },
    PlayIndex { index: usize },
    TogglePlay,
    Play,
    Pause,
    Stop,
    Next,
    Previous,
    Seek { position_secs: f64 },
    SetPlayMode { mode: PlayMode },
    Append { tracks: Vec<Track> },
    PlayNext { track: Track },
    PlayOrAppend { track: Track },
    Remove { index: usize },
    Clear,
}

impl QueueState {
    pub fn replace(&mut self, tracks: Vec<Track>, index: usize) {
        self.index = index.min(tracks.len().saturating_sub(1));
        self.tracks = tracks;
    }

    pub fn append(&mut self, tracks: Vec<Track>) {
        let mut seen: std::collections::HashSet<_> = self.tracks.iter().map(|track| track.id.clone()).collect();
        self.tracks.extend(tracks.into_iter().filter(|track| seen.insert(track.id.clone())));
    }

    pub fn insert_next(&mut self, track: Track) {
        if !self.tracks.iter().any(|existing| existing.id == track.id) {
            self.tracks.insert((self.index + 1).min(self.tracks.len()), track);
        }
    }

    pub fn remove(&mut self, index: usize) -> bool {
        if index >= self.tracks.len() {
            return false;
        }
        self.tracks.remove(index);
        let was_current = self.index == index;
        if index < self.index {
            self.index -= 1;
        }
        self.index = self.index.min(self.tracks.len().saturating_sub(1));
        was_current
    }

    pub fn advance(&self, direction: Direction, random: f64) -> Option<usize> {
        next_index(self.tracks.len(), self.index, self.mode, direction, random)
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Direction { Next, Previous, Ended }

pub fn next_index(len: usize, current: usize, mode: PlayMode, direction: Direction, random: f64) -> Option<usize> {
    if len == 0 { return None; }
    let current = current.min(len - 1);
    if len == 1 || (matches!(direction, Direction::Ended) && mode == PlayMode::RepeatOne) {
        return Some(current);
    }
    if mode == PlayMode::Shuffle {
        let draw = ((random * (len - 1) as f64) as usize).min(len - 2);
        return Some(draw + usize::from(draw >= current));
    }
    Some(match direction {
        Direction::Previous => if current == 0 { len - 1 } else { current - 1 },
        _ => (current + 1) % len,
    })
}
