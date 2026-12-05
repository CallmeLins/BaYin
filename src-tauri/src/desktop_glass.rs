use std::sync::Mutex;

use haze::{Haze, Style};
use serde::Deserialize;
use tauri::{State, WebviewWindow};

#[derive(Default)]
pub(crate) struct GlassState(Mutex<Option<Haze>>);

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum GlassMode {
    Off,
    Acrylic,
    Haze,
}

#[tauri::command]
pub(crate) fn set_desktop_glass(
    window: WebviewWindow,
    state: State<'_, GlassState>,
    mode: GlassMode,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Desktop glass is only available on the main window".into());
    }

    let mut active_haze = state.0.lock().map_err(|error| error.to_string())?;
    if matches!(mode, GlassMode::Haze) && active_haze.is_some() {
        return Ok(());
    }
    if let Some(haze) = active_haze.take() {
        haze.detach();
    }

    match mode {
        GlassMode::Off => {
            window_vibrancy::clear_acrylic(&window).map_err(|error| error.to_string())
        }
        GlassMode::Acrylic => {
            window_vibrancy::apply_acrylic(&window, None).map_err(|error| error.to_string())
        }
        GlassMode::Haze => {
            if !Haze::supported() {
                return Err("Windows host backdrop is not supported".into());
            }
            window_vibrancy::clear_acrylic(&window).map_err(|error| error.to_string())?;
            let style = Style::default().radius(10.0).strength(24.0);
            match Haze::attach(&window, style) {
                Ok(haze) => {
                    *active_haze = Some(haze);
                    Ok(())
                }
                Err(error) => {
                    if let Err(fallback_error) = window_vibrancy::apply_acrylic(&window, None) {
                        log::warn!("Failed to restore Acrylic after Haze error: {fallback_error}");
                    }
                    Err(error.to_string())
                }
            }
        }
    }
}
