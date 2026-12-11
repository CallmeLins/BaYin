use bayin_playback::{PlaybackCommand, SourceRef};
use bayin_system_media::models::{MediaControlEventType, MediaMetadata, PlaybackStatus};
use tauri::{AppHandle, Emitter, Manager};

use crate::audio_engine::{engine::AudioCommand, AudioEngineState};
use crate::audio_engine::source::AudioSource;
use crate::db::DbState;

pub(crate) fn dispatch(app: &AppHandle, command: PlaybackCommand) -> Result<(), String> {
    send(app, AudioCommand::Playback(command))
}

fn send(app: &AppHandle, command: AudioCommand) -> Result<(), String> {
    let engine = app.try_state::<AudioEngineState>().ok_or("Audio engine is not ready")?;
    let engine = engine.lock().map_err(|err| err.to_string())?;
    engine.try_send(command)
}

pub(crate) fn system_action(app: &AppHandle, action: MediaControlEventType) {
    let command = match action {
        MediaControlEventType::Play => PlaybackCommand::Play,
        MediaControlEventType::Pause => PlaybackCommand::Pause,
        MediaControlEventType::PlayPause => PlaybackCommand::TogglePlay,
        MediaControlEventType::Stop => PlaybackCommand::Stop,
        MediaControlEventType::Next => PlaybackCommand::Next,
        MediaControlEventType::Previous => PlaybackCommand::Previous,
        MediaControlEventType::SeekTo(position_secs) => PlaybackCommand::Seek { position_secs },
        MediaControlEventType::RefreshOutput => {
            #[cfg(target_os = "android")]
            if let Err(err) = send(app, AudioCommand::RefreshOutput) {
                log::warn!("Audio output refresh failed: {err}");
            }
            return;
        }
    };
    if let Err(err) = dispatch(app, command) { log::warn!("System playback command failed: {err}"); }
}

pub(crate) fn publish_track(app: &AppHandle, track: &bayin_playback::Track, duration: f64, position: f64) {
    let artwork = track.artwork_ref.as_ref().and_then(|hash| {
        use crate::utils::cover::CoverSize;
        let cache = app.try_state::<crate::commands::CoverCacheState>()?;
        let path = cache.0.lock().ok()?.get_cover_path(hash, CoverSize::Mid)?;
        if cfg!(target_os = "android") { Some(path.to_string_lossy().into_owned()) }
        else { url::Url::from_file_path(path).ok().map(|url| url.into()) }
    }).or_else(|| track.artwork_url.clone());
    bayin_system_media::update(app, Some(MediaMetadata {
        title: track.title.clone(), artist: Some(track.artist.clone()), album: Some(track.album.clone()),
        duration: Some(if duration > 0.0 { duration } else { track.duration_secs }), artwork_url: artwork,
    }), PlaybackStatus::Playing, position);
}

pub(crate) fn publish_status(app: &AppHandle, playing: bool, position: f64) {
    let status = if playing { PlaybackStatus::Playing } else { PlaybackStatus::Paused };
    bayin_system_media::update(app, None, status, position);
}

pub(crate) fn clear_media(app: &AppHandle) { bayin_system_media::clear_session(app); }

pub(crate) fn backfill_duration(app: &AppHandle, server_id: &str, song_id: &str, duration: f64) {
    if let Some(db) = app.try_state::<DbState>() {
        if let Ok(conn) = db.0.lock() {
            let _ = crate::db::songs::update_song_duration_by_server(&conn, server_id, song_id, duration);
        }
    }
}

pub(crate) fn resolve_source(app: &AppHandle, source: &SourceRef) -> Result<AudioSource, String> {
    match source {
        SourceRef::LocalFile { path } if !path.is_empty() && !path.contains("://") => {
            Ok(AudioSource::File(path.into()))
        }
        SourceRef::LocalFile { .. } => Err("Invalid local audio path".into()),
        SourceRef::Http { url } => AudioSource::http(url.clone(), None, None),
        SourceRef::GrantedFile { uri } => AudioSource::granted(app, uri),
        SourceRef::Stream { server_id, song_id } => {
            if let Some(root) = app.try_state::<crate::commands::CacheRootState>() {
                let cached = crate::utils::webdav::cached_path(&root.0, server_id, song_id);
                if cached.is_file() {
                    return Ok(AudioSource::File(cached));
                }
            }
            let db = app.try_state::<DbState>().ok_or("Library is not ready")?;
            let config = {
                let conn = db.0.lock().map_err(|err| err.to_string())?;
                crate::db::servers::load_resolved_stream_config(&conn, db.credential_store(), server_id)
                    .map_err(|err| err.to_string())?
                    .ok_or("Audio server no longer exists")?
            };
            let info = crate::source::get_stream_play_info(&config, song_id);
            AudioSource::from_connector(info, (server_id.clone(), song_id.clone()))
        }
    }
}

pub(crate) fn record_play(app: &AppHandle, track_id: &str) {
    if let Some(db) = app.try_state::<DbState>() {
        let result = db.0.lock().ok().map(|conn| crate::db::songs::record_play(&conn, track_id));
        match result {
            Some(Ok(())) => {
                let _ = app.emit("playback:recorded", track_id);
            }
            Some(Err(err)) => log::warn!("Failed to record play: {err}"),
            None => log::warn!("Could not lock library to record play"),
        }
    }
}
