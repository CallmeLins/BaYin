use bayin_playback::{PlaybackCommand, QueueState};
use tauri::{AppHandle, State};

use crate::playback::PlaybackDomainState;

#[tauri::command]
pub fn playback_dispatch(app: AppHandle, command: PlaybackCommand) -> Result<(), String> {
    crate::playback_control::dispatch(&app, command)
}

#[tauri::command]
pub fn playback_snapshot(domain: State<'_, PlaybackDomainState>) -> Result<QueueState, String> {
    domain.0.lock().map(|queue| queue.clone()).map_err(|err| format!("{err}"))
}
