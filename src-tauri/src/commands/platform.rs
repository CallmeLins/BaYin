#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformCapabilities {
    local_directory_scan: bool,
    document_import: bool,
    android_storage_permission: bool,
    system_media: bool,
    desktop_glass: Option<&'static str>,
    haze: bool,
}

#[tauri::command]
pub fn get_platform_capabilities() -> PlatformCapabilities {
    #[cfg(target_os = "windows")]
    let haze = haze::Haze::supported();
    #[cfg(not(target_os = "windows"))]
    let haze = false;

    PlatformCapabilities {
        local_directory_scan: cfg!(any(desktop, target_os = "android")),
        document_import: cfg!(mobile),
        android_storage_permission: cfg!(target_os = "android"),
        system_media: bayin_system_media::supported(),
        desktop_glass: if cfg!(target_os = "windows") { Some("windows") }
            else if cfg!(target_os = "macos") { Some("macos") } else { None },
        haze,
    }
}

#[cfg(mobile)]
#[tauri::command]
pub async fn import_audio_document(app: tauri::AppHandle) -> Result<Option<crate::models::ScannedSong>, String> {
    use tauri::{Emitter, Manager};
    use tauri_plugin_dialog::{DialogExt, FileAccessMode};

    tauri::async_runtime::spawn_blocking(move || {
        let Some(selection) = app.dialog().file()
            .add_filter("Audio", &["mp3", "flac", "wav", "m4a", "aac", "ogg", "opus", "aiff"])
            .set_file_access_mode(FileAccessMode::Copy)
            .blocking_pick_file() else { return Ok(None); };
        let reference = selection.to_string();
        let mut reader = match selection {
            tauri_plugin_dialog::FilePath::Url(url) => {
                crate::audio_engine::source::AudioSource::granted(&app, url.as_str())?.open()?.0
            }
            tauri_plugin_dialog::FilePath::Path(path) => {
                crate::audio_engine::source::AudioSource::File(path).open()?.0
            }
        };
        let directory = app.path().app_data_dir().map_err(|error| format!("{error}"))?.join("imported-audio");
        std::fs::create_dir_all(&directory).map_err(|error| format!("{error}"))?;
        let extension = std::path::Path::new(reference.split('?').next().unwrap_or_default()).extension()
            .and_then(|value| value.to_str()).filter(|value| value.len() <= 8 && value.bytes().all(|byte| byte.is_ascii_alphanumeric()))
            .unwrap_or("audio");
        let path = directory.join(format!("{:032x}.{extension}", rand::random::<u128>()));
        let result = (|| {
            let mut output = std::fs::OpenOptions::new().write(true).create_new(true).open(&path).map_err(|error| format!("{error}"))?;
            std::io::copy(&mut reader, &mut output).map_err(|error| format!("{error}"))?;
            drop(output);
            let (source, hint) = crate::audio_engine::source::AudioSource::File(path.clone()).open()?;
            let decoder = crate::audio_engine::decoder::AudioDecoder::open(source, hint.as_deref())?;
            let path_text = path.display().to_string();
            let title = reference.split('?').next().and_then(|reference| reference.rsplit('/').next())
                .filter(|name| !name.is_empty()).unwrap_or("Audio document");
            let mut song = crate::utils::audio::read_metadata(&path).unwrap_or_else(|_| crate::models::ScannedSong {
                id: format!("{:x}", md5::compute(path_text.as_bytes())), title: title.into(),
                duration: decoder.info.duration_secs, file_path: path_text,
                sample_rate: Some(decoder.info.sample_rate), channels: u8::try_from(decoder.info.channels).ok(),
                file_size: std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0),
                ..Default::default()
            });
            if path.file_stem().and_then(|stem| stem.to_str()) == Some(song.title.as_str()) {
                song.title = title.into();
            }
            let input = crate::db::SongInput {
                id: song.id.clone(), title: song.title.clone(), artist: song.artist.clone(), album: song.album.clone(),
                duration: song.duration, file_path: song.file_path.clone(), file_size: song.file_size as i64,
                is_hr: song.is_hr, is_sq: song.is_sq, cover_hash: song.cover_hash.clone(), server_song_id: None,
                stream_info: None, file_modified: song.file_modified, format: song.format.clone(),
                bit_depth: song.bit_depth, sample_rate: song.sample_rate, bitrate: song.bitrate, channels: song.channels,
                lyrics: None, created_at: None,
            };
            let db = app.state::<crate::db::DbState>();
            let mut conn = db.0.lock().map_err(|error| format!("{error}"))?;
            crate::db::songs::save_songs(&mut conn, &[input], "document", None).map_err(|error| format!("{error}"))?;
            drop(conn);
            let _ = app.emit("library-updated", ());
            Ok(song)
        })();
        if result.is_err() { let _ = std::fs::remove_file(&path); }
        result.map(Some)
    }).await.map_err(|error| format!("{error}"))?
}
