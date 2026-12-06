//! Subsonic API 工具函数
//! 支持 Navidrome、Subsonic、OpenSubsonic 等兼容服务器
use std::collections::HashSet;

use rand::Rng;
use reqwest::Client;
use serde::Deserialize;
use serde_json::Value;

use crate::models::{
    ConnectionTestResult, PingResponse, ScannedSong, StreamServerConfig,
    SubsonicPlaylistResponse, SubsonicPlaylistsResponse, SubsonicResponse, SubsonicSong,
};
use crate::utils::audio::extract_filename_from_path_str;
use crate::source::scan::control::ScanControl;
use crate::utils::datetime::parse_datetime_to_epoch_seconds;
use crate::utils::http::{build_blocking_client_for, build_client_for};

/// Lossless audio suffixes.
const LOSSLESS_SUFFIXES: &[&str] = &["flac", "wav", "ape", "aiff", "dsf", "dff", "alac"];
const SUBSONIC_API_VERSION: &str = "1.16.1";
const SUBSONIC_LEGACY_API_VERSION: &str = "1.12.0";
const SEARCH_PAGE_SIZE: u64 = 5000;
const ALBUM_PAGE_SIZE: u64 = 500;
const MAX_INVENTORY_PAGES: usize = 5000;

/// 生成 Subsonic API 认证参数
fn generate_auth_params(config: &StreamServerConfig, include_format: bool) -> Vec<(&str, String)> {
    let version = if config.legacy_auth {
        SUBSONIC_LEGACY_API_VERSION
    } else {
        SUBSONIC_API_VERSION
    };

    if config.legacy_auth {
        let mut params = vec![
            ("u", config.username.clone()),
            ("p", config.password.clone()),
            ("v", version.to_string()),
            ("c", "BaYin".to_string()),
        ];
        if include_format {
            params.push(("f", "json".to_string()));
        }
        return params;
    }

    let salt: String = rand::thread_rng()
        .sample_iter(&rand::distributions::Alphanumeric)
        .take(12)
        .map(char::from)
        .collect();

    let token = format!("{:x}", md5::compute(format!("{}{}", config.password, salt)));

    let mut params = vec![
        ("u", config.username.clone()),
        ("t", token),
        ("s", salt),
        ("v", version.to_string()),
        ("c", "BaYin".to_string()),
    ];
    if include_format {
        params.push(("f", "json".to_string()));
    }
    params
}

/// 鏋勫缓 API URL
/// Subsonic 服务器根地址（去尾斜杠）。供按主机构建连接 client（A7）。
fn base_url(config: &StreamServerConfig) -> String {
    config.server_url.trim_end_matches('/').to_string()
}

fn build_url(config: &StreamServerConfig, endpoint: &str) -> String {
    let base = config.server_url.trim_end_matches('/');
    format!("{}/rest/{}", base, endpoint)
}

fn build_cover_art_url(config: &StreamServerConfig, cover_id: &str) -> String {
    let base = config.server_url.trim_end_matches('/');
    let params = generate_auth_params(config, false);
    let query: String = params
        .iter()
        .map(|(k, v)| format!("{}={}", k, v))
        .collect::<Vec<_>>()
        .join("&");
    format!("{}/rest/getCoverArt?id={}&{}", base, cover_id, query)
}

fn music_folder_param(config: &StreamServerConfig) -> Option<(&'static str, String)> {
    let id = config.music_folder_id.as_ref()?.trim();
    if id.is_empty() {
        None
    } else {
        Some(("musicFolderId", id.to_string()))
    }
}

/// 测试连接
pub async fn test_connection(config: &StreamServerConfig) -> ConnectionTestResult {
    let client = match build_client_for(&base_url(config)) {
        Ok(c) => c,
        Err(e) => return ConnectionTestResult { success: false, message: e, server_version: None },
    };
    let url = build_url(config, "ping");
    let params = generate_auth_params(config, true);

    match client.get(&url).query(&params).send().await {
        Ok(response) => {
            if !response.status().is_success() {
                return ConnectionTestResult {
                    success: false,
                    message: format!("服务器返回错误: {}", response.status()),
                    server_version: None,
                };
            }

            match response.json::<SubsonicResponse<PingResponse>>().await {
                Ok(data) => {
                    let inner = data.subsonic_response;
                    if inner.status == "ok" {
                        ConnectionTestResult {
                            success: true,
                            message: "连接成功".to_string(),
                            server_version: Some(inner.version),
                        }
                    } else if let Some(error) = inner.error {
                        ConnectionTestResult {
                            success: false,
                            message: format!("认证失败: {}", error.message),
                            server_version: None,
                        }
                    } else {
                        ConnectionTestResult {
                            success: false,
                            message: "未知错误".to_string(),
                            server_version: None,
                        }
                    }
                }
                Err(e) => ConnectionTestResult {
                    success: false,
                    message: format!("解析响应失败: {}", e),
                    server_version: None,
                },
            }
        }
        Err(e) => ConnectionTestResult {
            success: false,
            message: format!("连接失败: {}", e),
            server_version: None,
        },
    }
}

/// 转换 Subsonic 歌曲为 ScannedSong
fn convert_song(song: &SubsonicSong, config: &StreamServerConfig) -> ScannedSong {
    let suffix = song.suffix.as_deref().unwrap_or("");
    let is_sq = LOSSLESS_SUFFIXES.contains(&suffix.to_lowercase().as_str());
    let is_hr = song.sampling_rate.map(|r| r > 44100).unwrap_or(false)
        || song.bit_depth.map(|d| d > 16).unwrap_or(false);

    // 构建封面 URL
    let cover_url = song
        .cover_art
        .as_ref()
        .map(|cover_id| build_cover_art_url(config, cover_id));

    // 标题为空时尝试从路径提取文件名
    let title = if song.title.is_empty() {
        song.path
            .as_ref()
            .and_then(|p| extract_filename_from_path_str(p))
            .unwrap_or_else(|| song.id.clone())
    } else {
        song.title.clone()
    };

    ScannedSong {
        id: song.id.clone(),
        title,
        artist: song
            .artist
            .clone()
            .unwrap_or_else(|| "Unknown Artist".to_string()),
        album: song
            .album
            .clone()
            .unwrap_or_else(|| "Unknown Album".to_string()),
        duration: song.duration.unwrap_or(0) as f64,
        file_path: song.path.clone().unwrap_or_default(),
        file_size: song.size.unwrap_or(0),
        cover_url,
        cover_hash: None,
        file_modified: None,
        is_hr: Some(is_hr),
        is_sq: Some(is_sq),
        format: song.suffix.as_ref().map(|s| s.to_uppercase()),
        bit_depth: song.bit_depth.and_then(|value| u8::try_from(value).ok()),
        sample_rate: song.sampling_rate,
        bitrate: song.bit_rate,
        channels: None,
        created_at: song.created.as_deref().and_then(parse_datetime_to_epoch_seconds),
    }
}

/// Scan all songs from a Subsonic-compatible server.
async fn request_subsonic_value(
    client: &Client,
    config: &StreamServerConfig,
    endpoint: &str,
    extra_params: Vec<(&str, String)>,
) -> Result<Value, String> {
    let url = build_url(config, endpoint);
    let mut params = generate_auth_params(config, true);
    params.extend(extra_params);

    let response = client
        .get(&url)
        .query(&params)
        .send()
        .await
        .map_err(|e| format!("请求失败: {}", e))?;

    if !response.status().is_success() {
        return Err(format!("请求失败: HTTP {}", response.status()));
    }

    let root: Value = response
        .json()
        .await
        .map_err(|e| format!("解析响应失败: {}", e))?;

    checked_response(&root, config, endpoint)
}

fn checked_response(root: &Value, config: &StreamServerConfig, endpoint: &str) -> Result<Value, String> {
    let sub = root
        .get("subsonic-response")
        .and_then(|v| v.as_object())
        .ok_or_else(|| "解析响应失败: 缺少 subsonic-response".to_string())?;

    let status = sub
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    if status != "ok" {
        let code = sub
            .get("error")
            .and_then(|e| e.get("code"))
            .and_then(|v| v.as_i64())
            .unwrap_or_default();
        let msg = sub
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|v| v.as_str())
            .unwrap_or("未知错误");
        log::debug!(
            "[subsonic-debug] endpoint={} auth={} musicFolderId={} api_error_code={} api_error_msg={}",
            endpoint,
            if config.legacy_auth { "legacy" } else { "token" },
            config.music_folder_id.as_deref().unwrap_or("<none>"),
            code,
            msg
        );
        return Err(format!("API 错误: {}", msg));
    }

    Ok(Value::Object(sub.clone()))
}

fn looks_like_song_object(map: &serde_json::Map<String, Value>) -> bool {
    if !map.contains_key("id") {
        return false;
    }
    map.contains_key("title")
        || map.contains_key("artist")
        || map.contains_key("album")
        || map.contains_key("duration")
        || map.contains_key("suffix")
        || map.contains_key("path")
        || map.contains_key("contentType")
        || map.contains_key("bitRate")
        || map.contains_key("samplingRate")
        || map.contains_key("coverArt")
        || map.contains_key("track")
}

fn collect_songs_from_value(value: &Value, out: &mut Vec<SubsonicSong>, depth: usize) -> Result<(), String> {
    if depth > 4 {
        return Err("Subsonic 曲目响应嵌套过深".into());
    }

    match value {
        Value::Array(items) => {
            for item in items {
                collect_songs_from_value(item, out, depth + 1)?;
            }
        }
        Value::Object(map) => {
            if looks_like_song_object(map) {
                let song: SubsonicSong = serde_json::from_value(value.clone())
                    .map_err(|err| format!("Subsonic 曲目解析失败: {err}"))?;
                if song.id.trim().is_empty() {
                    return Err("Subsonic 曲目缺少 ID".into());
                }
                out.push(song);
                return Ok(());
            }

            let mut has_entries = false;
            for key in ["song", "songs", "entry", "child", "track", "items", "data"] {
                if let Some(next) = map.get(key) {
                    has_entries = true;
                    collect_songs_from_value(next, out, depth + 1)?;
                }
            }
            if !has_entries {
                return Err("Subsonic 曲目响应含有无效条目".into());
            }
        }
        Value::Null if depth == 0 => {}
        _ => return Err("Subsonic 曲目响应格式无效".into()),
    }
    Ok(())
}

fn inventory_object<'a>(sub: &'a Value, key: &str) -> Result<&'a serde_json::Map<String, Value>, String> {
    sub.get(key).and_then(Value::as_object).ok_or_else(|| format!("Subsonic 响应缺少有效的 {key}"))
}

fn entries(value: Option<&Value>) -> Result<&[Value], String> {
    match value {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(items)) => Ok(items),
        Some(item @ Value::Object(_)) => Ok(std::slice::from_ref(item)),
        _ => Err("Subsonic 列表响应格式无效".into()),
    }
}

fn inventory_ids(value: Option<&Value>) -> Result<Vec<String>, String> {
    entries(value)?.iter().map(|item| {
        item.get("id").and_then(Value::as_str).filter(|id| !id.trim().is_empty())
            .map(str::to_owned).ok_or_else(|| "Subsonic 列表条目缺少有效 ID".into())
    }).collect()
}

fn extract_search3_songs(sub: &Value) -> Result<Vec<SubsonicSong>, String> {
    let result = inventory_object(sub, "searchResult3")?;
    let mut songs = Vec::new();
    for key in ["song", "songs", "entry", "child", "track", "items", "data"] {
        if let Some(value) = result.get(key) {
            collect_songs_from_value(value, &mut songs, 0)?;
        }
    }
    Ok(songs)
}

fn extract_album_songs(sub: &Value) -> Result<Vec<SubsonicSong>, String> {
    let album = inventory_object(sub, "album")?;
    let mut songs = Vec::new();
    for key in ["song", "songs", "entry", "child", "items", "data"] {
        if let Some(value) = album.get(key) {
            collect_songs_from_value(value, &mut songs, 0)?;
        }
    }
    if album.get("songCount").and_then(Value::as_u64).is_some_and(|count| count != songs.len() as u64) {
        return Err("Subsonic 专辑曲目数量与响应不符".into());
    }
    Ok(songs)
}

#[cfg(test)]
mod inventory_tests {
    use super::*;
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    #[test]
    fn malformed_tracks_are_not_silently_dropped() {
        let valid = json!({"id": "song", "title": "Song"});
        assert!(extract_search3_songs(&json!({"searchResult3": {"song": [valid, {"title": "Missing ID"}]}})).is_err());
        assert!(extract_album_songs(&json!({"album": {"songCount": 1}})).is_err());
        assert!(extract_search3_songs(&json!({"searchResult3": {}})).unwrap().is_empty());
    }

    #[test]
    fn a_failed_album_request_rejects_the_entire_fallback() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let config = StreamServerConfig {
            server_type: crate::models::ServerType::Navidrome,
            server_name: "Test".into(),
            server_url: format!("http://{}", listener.local_addr().unwrap()),
            username: "test".into(),
            password: String::new(),
            legacy_auth: false,
            music_folder_id: None,
            base_path: None,
            access_token: None,
            user_id: None,
        };
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let request: Vec<_> = BufReader::new(&mut stream).lines().map(Result::unwrap)
                    .take_while(|line| !line.is_empty()).collect();
                let response = if request[0].contains("id=failed") {
                    json!({"status": "failed", "error": {"code": 70, "message": "Album unavailable"}})
                } else {
                    json!({"status": "ok", "album": {"songCount": 1, "song": {"id": "track", "title": "Track"}}})
                };
                let body = json!({"subsonic-response": response}).to_string();
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
            }
        });
        let result = fetch_inventory_details(&config, "getAlbum", &["ok".into(), "failed".into()], &ScanControl::default(), extract_album_songs);
        assert!(result.unwrap_err().contains("Album unavailable"));
        server.join().unwrap();
    }
}

async fn fetch_songs_via_search3(
    client: &Client,
    config: &StreamServerConfig,
    control: &ScanControl,
) -> Result<Vec<SubsonicSong>, String> {
    let mut songs = Vec::new();
    let mut offset = 0_u64;
    let mut seen = HashSet::new();

    for _ in 0..MAX_INVENTORY_PAGES {
        control.check()?;
        let mut params = vec![
            ("query", "".to_string()),
            ("songCount", SEARCH_PAGE_SIZE.to_string()),
            ("songOffset", offset.to_string()),
            ("albumCount", "0".to_string()),
            ("albumOffset", "0".to_string()),
            ("artistCount", "0".to_string()),
            ("artistOffset", "0".to_string()),
        ];
        if let Some(param) = music_folder_param(config) {
            params.push(param);
        }

        let sub = request_subsonic_value(
            client,
            config,
            "search3",
            params,
        )
        .await?;

        let page_songs = extract_search3_songs(&sub)?;
        let count = page_songs.len() as u64;
        if count == 0 {
            return Ok(songs);
        }
        if page_songs.iter().any(|song| !seen.insert(song.id.clone())) {
            return Err("Subsonic 搜索分页包含重复曲目".into());
        }
        songs.extend(page_songs);
        offset += count;
    }

    Err("Subsonic 搜索超过分页上限".into())
}

async fn fetch_album_ids_via_album_list2(
    client: &Client,
    config: &StreamServerConfig,
    control: &ScanControl,
) -> Result<Vec<String>, String> {
    let mut album_ids = Vec::new();
    let mut seen = HashSet::new();
    let mut offset = 0_u64;

    for _ in 0..MAX_INVENTORY_PAGES {
        control.check()?;
        let mut params = vec![
            ("type", "alphabeticalByName".to_string()),
            ("size", ALBUM_PAGE_SIZE.to_string()),
            ("offset", offset.to_string()),
        ];
        if let Some(param) = music_folder_param(config) {
            params.push(param);
        }

        let data = request_subsonic_value(
            client,
            config,
            "getAlbumList2",
            params,
        )
        .await?;

        let albums = inventory_ids(inventory_object(&data, "albumList2")?.get("album"))?;
        let count = albums.len() as u64;
        if count == 0 {
            return Ok(album_ids);
        }
        if albums.iter().any(|id| !seen.insert(id.clone())) {
            return Err("Subsonic 专辑分页包含重复条目".into());
        }

        album_ids.extend(albums);
        offset += count;
    }

    Err("Subsonic 专辑列表超过分页上限".into())
}

async fn fetch_artist_ids(
    client: &Client,
    config: &StreamServerConfig,
) -> Result<Vec<String>, String> {
    let mut params = Vec::new();
    if let Some(param) = music_folder_param(config) {
        params.push(param);
    }
    let data = request_subsonic_value(client, config, "getArtists", params).await?;

    let mut artist_ids = Vec::new();
    let mut seen = HashSet::new();
    let indexes = entries(inventory_object(&data, "artists")?.get("index"))?;

    for index in indexes {
        let index = index.as_object().ok_or("Subsonic 艺人索引格式无效")?;
        let artists = inventory_ids(index.get("artist"))?;
        for artist in artists {
            if seen.insert(artist.clone()) {
                artist_ids.push(artist);
            }
        }
    }

    Ok(artist_ids)
}

async fn fetch_album_ids_via_artists(
    client: &Client,
    config: &StreamServerConfig,
    control: &ScanControl,
) -> Result<Vec<String>, String> {
    let artist_ids = fetch_artist_ids(client, config).await?;
    let mut album_ids = fetch_inventory_details(config, "getArtist", &artist_ids, control, |data| {
        let artist = inventory_object(data, "artist")?;
        let ids = inventory_ids(artist.get("album"))?;
        if artist.get("albumCount").and_then(Value::as_u64).is_some_and(|count| count != ids.len() as u64) {
            return Err("Subsonic 艺人专辑数量与响应不符".into());
        }
        Ok(ids)
    })?;
    let mut seen = HashSet::new();
    album_ids.retain(|id| seen.insert(id.clone()));
    Ok(album_ids)
}

fn fetch_inventory_details<T: Send>(
    config: &StreamServerConfig,
    endpoint: &str,
    ids: &[String],
    control: &ScanControl,
    parse: impl Fn(&Value) -> Result<Vec<T>, String> + Sync,
) -> Result<Vec<T>, String> {
    use rayon::prelude::*;

    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let client = build_blocking_client_for(&base_url(config))?;
    let url = build_url(config, endpoint);
    let mut inventory = Vec::new();
    for chunk in ids.chunks(16) {
        let results = chunk.par_iter().map(|id| {
            control.check()?;
            let mut params = generate_auth_params(config, true);
            params.push(("id", id.clone()));
            let response = client.get(&url).query(&params).send()
                .map_err(|err| format!("{endpoint} 请求失败: {}", err.without_url()))?;
            if !response.status().is_success() {
                return Err(format!("{endpoint} HTTP {}", response.status()));
            }
            let root = response.json().map_err(|err| format!("{endpoint} 解析失败: {err}"))?;
            parse(&checked_response(&root, config, endpoint)?)
        }).collect::<Vec<_>>();
        for result in results {
            inventory.extend(result?);
        }
    }
    Ok(inventory)
}

fn dedupe_songs_by_id(songs: Vec<SubsonicSong>) -> Vec<SubsonicSong> {
    let mut seen = HashSet::new();
    let mut deduped = Vec::new();
    for song in songs {
        if seen.insert(song.id.clone()) {
            deduped.push(song);
        }
    }
    deduped
}

fn is_auth_mechanism_error(err: &str) -> bool {
    let lower = err.to_lowercase();
    lower.contains("provided authentication mechanism not supported")
        || lower.contains("authentication mechanism not supported")
}

async fn fetch_all_songs_once(config: &StreamServerConfig, control: &ScanControl) -> Result<Vec<ScannedSong>, String> {
    let client = build_client_for(&base_url(config))?;
    let mut search_error: Option<String> = None;
    let mut album_error = None;
    log::debug!(
        "[subsonic-debug] scan_start server={} auth={} musicFolderId={}",
        config.server_url,
        if config.legacy_auth { "legacy" } else { "token" },
        config.music_folder_id.as_deref().unwrap_or("<none>")
    );

    match fetch_songs_via_search3(&client, config, control).await {
        Ok(songs) if !songs.is_empty() => {
            log::debug!("[subsonic-debug] strategy=search3 songs={}", songs.len());
            return Ok(dedupe_songs_by_id(songs)
                .into_iter()
                .map(|song| convert_song(&song, config))
                .collect());
        }
        Ok(_) => {
            log::debug!("[subsonic-debug] strategy=search3 songs=0 -> fallback");
        }
        Err(err) => {
            log::debug!("[subsonic-debug] strategy=search3 failed -> fallback, err={}", err);
            search_error = Some(err);
        }
    }

    control.check()?;
    match fetch_album_ids_via_album_list2(&client, config, control).await {
        Ok(album_ids) => {
            log::debug!("[subsonic-debug] strategy=getAlbumList2 album_ids={}", album_ids.len());
            match fetch_inventory_details(config, "getAlbum", &album_ids, control, extract_album_songs) {
                Ok(songs) if !songs.is_empty() => {
                    log::debug!("[subsonic-debug] strategy=getAlbumList2+getAlbum songs={}", songs.len());
                    return Ok(dedupe_songs_by_id(songs)
                        .into_iter()
                        .map(|song| convert_song(&song, config))
                        .collect());
                }
                Ok(_) => {
                    log::debug!("[subsonic-debug] strategy=getAlbumList2+getAlbum songs=0 -> artist fallback");
                }
                Err(err) => {
                    return Err(format!("Subsonic 专辑扫描未完成: {err}"));
                }
            }
        }
        Err(err) => {
            log::debug!("[subsonic-debug] strategy=getAlbumList2 failed: {}", err);
            album_error = Some(err);
        }
    }

    control.check()?;
    let album_ids = fetch_album_ids_via_artists(&client, config, control).await.map_err(|err| {
        match (&search_error, &album_error) {
            (Some(search), Some(albums)) => format!("Subsonic 扫描未完成: {err}; {search}; {albums}"),
            _ => err,
        }
    })?;
    log::debug!("[subsonic-debug] strategy=getArtists+getArtist album_ids={}", album_ids.len());
    let songs = fetch_inventory_details(config, "getAlbum", &album_ids, control, extract_album_songs)?;
    if !songs.is_empty() {
        log::debug!("[subsonic-debug] strategy=getArtists+getArtist+getAlbum songs={}", songs.len());
        return Ok(dedupe_songs_by_id(songs)
            .into_iter()
            .map(|song| convert_song(&song, config))
            .collect());
    }

    if let Some(err) = album_error {
        let search_error = search_error.unwrap_or_default();
        return Err(format!("无法确认 Subsonic 曲库为空: {err}; {search_error}"));
    }
    Ok(Vec::new())
}

pub async fn fetch_all_songs(config: &StreamServerConfig, control: &ScanControl) -> Result<Vec<ScannedSong>, String> {
    match fetch_all_songs_once(config, control).await {
        Ok(songs) => Ok(songs),
        Err(err) if is_auth_mechanism_error(&err) => {
            let mut retry_config = config.clone();
            retry_config.legacy_auth = !config.legacy_auth;
            log::debug!(
                "Subsonic auth mode rejected, retrying with {} auth",
                if retry_config.legacy_auth {
                    "legacy"
                } else {
                    "token"
                }
            );
            fetch_all_songs_once(&retry_config, control)
                .await
                .map_err(|retry_err| format!("{}; retry failed: {}", err, retry_err))
        }
        Err(err) => Err(err),
    }
}

// ============ Playlists ============

/// Fetch playlist summaries from a Subsonic-compatible server (Navidrome/OpenSubsonic/Subsonic).
pub async fn fetch_playlists(config: &StreamServerConfig) -> Result<Vec<(String, String, u32, Option<String>)>, String> {
    let client = build_client_for(&base_url(config))?;
    let url = build_url(config, "getPlaylists");
    let params = generate_auth_params(config, true);

    let response = client
        .get(&url)
        .query(&params)
        .send()
        .await
        .map_err(|e| format!("请求失败: {}", e))?;

    if !response.status().is_success() {
        return Err(format!("请求失败: HTTP {}", response.status()));
    }

    let data: SubsonicResponse<SubsonicPlaylistsResponse> = response
        .json()
        .await
        .map_err(|e| format!("解析响应失败: {}", e))?;

    let inner = data.subsonic_response;
    if inner.status != "ok" {
        let msg = inner
            .error
            .map(|e| e.message)
            .unwrap_or_else(|| "未知错误".to_string());
        return Err(msg);
    }

    let playlists = inner
        .data
        .and_then(|d| d.playlists)
        .and_then(|p| p.playlist)
        .map(|p| p.into_vec())
        .unwrap_or_default();

    Ok(playlists
        .into_iter()
        .map(|p| (p.id, p.name, p.song_count.unwrap_or(0), p.changed))
        .collect())
}

/// Fetch playlist track ids from a Subsonic-compatible server.
pub async fn fetch_playlist_song_ids(
    config: &StreamServerConfig,
    playlist_id: &str,
) -> Result<Vec<String>, String> {
    Ok(fetch_playlist_tracks(config, playlist_id)
        .await?
        .into_iter()
        .map(|(id, _, _, _, _)| id)
        .collect())
}

pub async fn fetch_playlist_tracks(
    config: &StreamServerConfig,
    playlist_id: &str,
) -> Result<Vec<(String, Option<String>, Option<String>, Option<String>, Option<String>)>, String> {
    let client = build_client_for(&base_url(config))?;
    let url = build_url(config, "getPlaylist");
    let mut params = generate_auth_params(config, true);
    params.push(("id", playlist_id.to_string()));

    let response = client
        .get(&url)
        .query(&params)
        .send()
        .await
        .map_err(|e| format!("请求失败: {}", e))?;

    if !response.status().is_success() {
        return Err(format!("请求失败: HTTP {}", response.status()));
    }

    let data: SubsonicResponse<SubsonicPlaylistResponse> = response
        .json()
        .await
        .map_err(|e| format!("解析响应失败: {}", e))?;

    let inner = data.subsonic_response;
    if inner.status != "ok" {
        let msg = inner
            .error
            .map(|e| e.message)
            .unwrap_or_else(|| "未知错误".to_string());
        return Err(msg);
    }

    let entries = inner
        .data
        .and_then(|d| d.playlist)
        .and_then(|p| p.entry)
        .map(|e| e.into_vec())
        .unwrap_or_default();

    Ok(entries
        .into_iter()
        .map(|e| {
            let cover_url = e
                .cover_art
                .as_deref()
                .map(|cover_id| build_cover_art_url(config, cover_id));
            (e.id, e.title, e.artist, e.album, cover_url)
        })
        .collect())
}

/// Append songs to a Subsonic-compatible playlist.
pub async fn add_songs_to_playlist(
    config: &StreamServerConfig,
    playlist_id: &str,
    song_ids: &[String],
) -> Result<(), String> {
    if song_ids.is_empty() {
        return Ok(());
    }

    let client = build_client_for(&base_url(config))?;
    let url = build_url(config, "updatePlaylist");
    let mut params = generate_auth_params(config, true);
    params.push(("playlistId", playlist_id.to_string()));
    for song_id in song_ids {
        params.push(("songIdToAdd", song_id.clone()));
    }

    let response = client
        .post(&url)
        .query(&params)
        .send()
        .await
        .map_err(|e| format!("Request failed: {}", e))?;

    if !response.status().is_success() {
        return Err(format!("Request failed: HTTP {}", response.status()));
    }

    let data: SubsonicResponse<serde_json::Value> = response
        .json()
        .await
        .map_err(|e| format!("Failed to parse response: {}", e))?;

    let inner = data.subsonic_response;
    if inner.status != "ok" {
        let msg = inner
            .error
            .map(|e| e.message)
            .unwrap_or_else(|| "Unknown error".to_string());
        return Err(msg);
    }

    Ok(())
}

pub async fn create_playlist(
    config: &StreamServerConfig,
    name: &str,
    song_ids: &[String],
) -> Result<(), String> {
    let client = build_client_for(&base_url(config))?;
    let url = build_url(config, "createPlaylist");
    let mut params = generate_auth_params(config, true);
    params.push(("name", name.to_string()));
    for song_id in song_ids {
        params.push(("songId", song_id.clone()));
    }

    let response = client
        .post(&url)
        .query(&params)
        .send()
        .await
        .map_err(|e| format!("Request failed: {}", e))?;

    if !response.status().is_success() {
        return Err(format!("Request failed: HTTP {}", response.status()));
    }

    let data: SubsonicResponse<serde_json::Value> = response
        .json()
        .await
        .map_err(|e| format!("Failed to parse response: {}", e))?;

    let inner = data.subsonic_response;
    if inner.status != "ok" {
        let msg = inner
            .error
            .map(|e| e.message)
            .unwrap_or_else(|| "Unknown error".to_string());
        return Err(msg);
    }

    Ok(())
}

pub async fn rename_playlist(
    config: &StreamServerConfig,
    playlist_id: &str,
    name: &str,
) -> Result<(), String> {
    let client = build_client_for(&base_url(config))?;
    let url = build_url(config, "updatePlaylist");
    let mut params = generate_auth_params(config, true);
    params.push(("playlistId", playlist_id.to_string()));
    params.push(("name", name.to_string()));

    let response = client
        .post(&url)
        .query(&params)
        .send()
        .await
        .map_err(|e| format!("Request failed: {}", e))?;

    if !response.status().is_success() {
        return Err(format!("Request failed: HTTP {}", response.status()));
    }

    let data: SubsonicResponse<serde_json::Value> = response
        .json()
        .await
        .map_err(|e| format!("Failed to parse response: {}", e))?;

    let inner = data.subsonic_response;
    if inner.status != "ok" {
        let msg = inner
            .error
            .map(|e| e.message)
            .unwrap_or_else(|| "Unknown error".to_string());
        return Err(msg);
    }

    Ok(())
}

pub async fn delete_playlist(
    config: &StreamServerConfig,
    playlist_id: &str,
) -> Result<(), String> {
    let client = build_client_for(&base_url(config))?;
    let url = build_url(config, "deletePlaylist");
    let mut params = generate_auth_params(config, true);
    params.push(("id", playlist_id.to_string()));

    let response = client
        .post(&url)
        .query(&params)
        .send()
        .await
        .map_err(|e| format!("Request failed: {}", e))?;

    if !response.status().is_success() {
        return Err(format!("Request failed: HTTP {}", response.status()));
    }

    let data: SubsonicResponse<serde_json::Value> = response
        .json()
        .await
        .map_err(|e| format!("Failed to parse response: {}", e))?;

    let inner = data.subsonic_response;
    if inner.status != "ok" {
        let msg = inner
            .error
            .map(|e| e.message)
            .unwrap_or_else(|| "Unknown error".to_string());
        return Err(msg);
    }

    Ok(())
}

pub async fn remove_playlist_indexes(
    config: &StreamServerConfig,
    playlist_id: &str,
    indexes: &[usize],
) -> Result<(), String> {
    if indexes.is_empty() {
        return Ok(());
    }

    let client = build_client_for(&base_url(config))?;
    let url = build_url(config, "updatePlaylist");
    let mut params = generate_auth_params(config, true);
    params.push(("playlistId", playlist_id.to_string()));
    for index in indexes {
        params.push(("songIndexToRemove", index.to_string()));
    }

    let response = client
        .post(&url)
        .query(&params)
        .send()
        .await
        .map_err(|e| format!("Request failed: {}", e))?;

    if !response.status().is_success() {
        return Err(format!("Request failed: HTTP {}", response.status()));
    }

    let data: SubsonicResponse<serde_json::Value> = response
        .json()
        .await
        .map_err(|e| format!("Failed to parse response: {}", e))?;

    let inner = data.subsonic_response;
    if inner.status != "ok" {
        let msg = inner
            .error
            .map(|e| e.message)
            .unwrap_or_else(|| "Unknown error".to_string());
        return Err(msg);
    }

    Ok(())
}

/// Build stream URL for a song.
pub fn get_stream_url(config: &StreamServerConfig, song_id: &str) -> String {
    let base = config.server_url.trim_end_matches('/');
    // Stream endpoint does not need `f=json`.
    let params = generate_auth_params(config, false);
    let query: String = params
        .iter()
        .map(|(k, v)| format!("{}={}", k, v))
        .collect::<Vec<_>>()
        .join("&");
    format!("{}/rest/stream?id={}&{}", base, song_id, query)
}

/// OpenSubsonic structured lyrics payload.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetLyricsBySongIdResponse {
    pub lyrics_list: Option<LyricsList>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricsList {
    pub structured_lyrics: Option<Vec<StructuredLyrics>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StructuredLyrics {
    pub synced: Option<bool>,
    pub line: Option<Vec<LyricLine>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricLine {
    pub start: Option<u64>,
    pub value: Option<String>,
}

/// Get song lyrics.
pub async fn get_lyrics(config: &StreamServerConfig, song_id: &str) -> Option<String> {
    let client = build_client_for(&base_url(config)).ok()?;

    // First try `getLyricsBySongId` (OpenSubsonic extension, supports synced lyrics).
    let url = build_url(config, "getLyricsBySongId");
    let mut params = generate_auth_params(config, true);
    params.push(("id", song_id.to_string()));

    if let Ok(response) = client.get(&url).query(&params).send().await {
        if response.status().is_success() {
            if let Ok(data) = response
                .json::<SubsonicResponse<GetLyricsBySongIdResponse>>()
                .await
            {
                if data.subsonic_response.status == "ok" {
                    if let Some(lyrics_data) = data.subsonic_response.data {
                        if let Some(lyrics_list) = lyrics_data.lyrics_list {
                            if let Some(structured) = lyrics_list.structured_lyrics {
                                // Prefer synced lyrics.
                                for sl in &structured {
                                    if sl.synced == Some(true) {
                                        if let Some(lines) = &sl.line {
                                            let lrc = lines
                                                .iter()
                                                .filter_map(|l| {
                                                    let start = l.start.unwrap_or(0);
                                                    let value = l.value.as_ref()?;
                                                    let mins = start / 60000;
                                                    let secs = (start % 60000) / 1000;
                                                    let ms = (start % 1000) / 10;
                                                    Some(format!(
                                                        "[{:02}:{:02}.{:02}]{}",
                                                        mins, secs, ms, value
                                                    ))
                                                })
                                                .collect::<Vec<_>>()
                                                .join("\n");
                                            if !lrc.is_empty() {
                                                return Some(lrc);
                                            }
                                        }
                                    }
                                }
                                // Fallback to unsynced lyrics when no synced lyrics exist.
                                for sl in &structured {
                                    if let Some(lines) = &sl.line {
                                        let text = lines
                                            .iter()
                                            .filter_map(|l| l.value.as_ref())
                                            .cloned()
                                            .collect::<Vec<_>>()
                                            .join("\n");
                                        if !text.is_empty() {
                                            return Some(text);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    None
}

