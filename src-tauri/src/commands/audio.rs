use crate::audio_engine::engine::{AudioCommand, PlaybackState};
use crate::audio_engine::AudioEngineState;
use tauri::State;

#[tauri::command]
pub fn audio_set_volume(volume: f32, engine: State<'_, AudioEngineState>) {
    let engine = match engine.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    engine.send(AudioCommand::SetVolume { volume });
}

#[tauri::command]
pub fn audio_set_eq_bands(gains: Vec<f32>, engine: State<'_, AudioEngineState>) {
    if gains.len() != 10 {
        return;
    }
    let mut arr = [0.0f32; 10];
    arr.copy_from_slice(&gains);
    let engine = match engine.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    engine.send(AudioCommand::SetEqBands { gains: arr });
}

#[tauri::command]
pub fn audio_set_eq_enabled(enabled: bool, engine: State<'_, AudioEngineState>) {
    let engine = match engine.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    engine.send(AudioCommand::SetEqEnabled { enabled });
}

#[tauri::command]
pub fn audio_enable_visualization(enabled: bool, engine: State<'_, AudioEngineState>) {
    let engine = match engine.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    engine.send(AudioCommand::EnableVisualization { enabled });
}

#[tauri::command]
pub fn audio_get_state(engine: State<'_, AudioEngineState>) -> PlaybackState {
    let engine = match engine.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    engine.state.lock()
        .map(|state| state.clone())
        .unwrap_or_default()
}
