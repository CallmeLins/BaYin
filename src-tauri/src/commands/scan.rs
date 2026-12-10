//! Advanced scanning commands with incremental scan and progress events

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use rayon::prelude::*;
use tauri::{AppHandle, Emitter, Manager, State};
use walkdir::WalkDir;

use crate::commands::CoverCacheState;
use crate::db::{self, DbState, SongInput};
use crate::models::{
    LocalScanOptions, ScanMode, ScanPhase, ScanProgress, ScanResult, StreamScanOptions,
};
use crate::source::scan::control::ScanControl;
use crate::utils::audio::{is_audio_file, read_metadata_with_cover};

#[derive(Default)]
pub struct ManualScanState(Mutex<Option<(String, ScanControl)>>);

impl ManualScanState {
    fn control(&self, id: Option<&str>) -> Result<ScanControl, String> {
        let active = self.0.lock().map_err(|err| err.to_string())?;
        match (id, active.as_ref()) {
            (Some(id), Some((active_id, control))) if id == active_id => Ok(control.clone()),
            (None, None) => Ok(ScanControl::default()),
            _ => Err("scan session is not available".into()),
        }
    }
}

#[tauri::command]
pub fn begin_manual_scan(state: State<'_, ManualScanState>, scan_id: String) -> Result<(), String> {
    let mut active = state.0.lock().map_err(|err| err.to_string())?;
    if active.is_some() {
        return Err("another scan is still running".into());
    }
    *active = Some((scan_id, ScanControl::default()));
    Ok(())
}

#[tauri::command]
pub async fn cancel_manual_scan(state: State<'_, ManualScanState>, scan_id: String) -> Result<(), String> {
    state.control(Some(&scan_id))?.cancel();
    Ok(())
}

#[tauri::command]
pub fn end_manual_scan(state: State<'_, ManualScanState>, scan_id: String) -> Result<(), String> {
    let mut active = state.0.lock().map_err(|err| err.to_string())?;
    if active.as_ref().is_some_and(|(id, _)| *id == scan_id) {
        *active = None;
    }
    Ok(())
}

/// Emit scan progress event
fn emit_progress(app: &AppHandle, progress: &ScanProgress) {
    let _ = app.emit("scan-progress", progress);
}

/// Scan local directories to database with progress events
#[tauri::command]
pub async fn scan_local_to_db(
    app: AppHandle,
    options: LocalScanOptions,
    scan_id: Option<String>,
) -> Result<ScanResult, String> {
    let control = app.state::<ManualScanState>().control(scan_id.as_deref())?;
    tauri::async_runtime::spawn_blocking(move || scan_local_blocking(&app, options, &control))
        .await
        .map_err(|err| format!("本地扫描任务失败: {err}"))?
}

pub(crate) fn scan_local_blocking(
    app: &AppHandle,
    options: LocalScanOptions,
    control: &ScanControl,
) -> Result<ScanResult, String> {
    static LOCAL_SCAN: Mutex<()> = Mutex::new(());
    let _scan = LOCAL_SCAN.lock().map_err(|err| err.to_string())?;
    control.check()?;
    let db = app.state::<DbState>();
    let cover_cache = app.state::<CoverCacheState>();
    let start_time = Instant::now();
    let min_duration = options.min_duration.unwrap_or(0.0);
    validate_local_roots(&options.directories)?;

    // Get cover cache for use in parallel processing
    let cache = cover_cache.0.lock().map_err(|e| e.to_string())?.clone_arc();

    // 断点续扫：source_key 稳定地由目录集合生成（排序后拼接），
    // 这样同一组扫描目录在多次调用间能命中同一条 scan_resume。
    let mut dirs_sorted = options.directories.clone();
    dirs_sorted.sort();
    dirs_sorted.dedup();
    let source_key = format!(
        "local-v2:{}",
        serde_json::to_string(&dirs_sorted).map_err(|err| err.to_string())?
    );
    // 上次收集到的待处理文件清单（resume 状态内容，换行分隔的绝对路径）。
    let mut resumed_paths: Option<Vec<PathBuf>> = None;

    if options.resume {
        // 尝试读取断点：若存在，说明上次扫描在落库前被中断，
        // 直接复用上次收集的文件清单，跳过整棵目录树的重新遍历。
        let prev: Option<crate::db::ScanResumeState> = {
            let conn = db.0.lock().map_err(|e| e.to_string())?;
            db::load_resume(&conn, &source_key).map_err(|e| e.to_string())?
        };

        if let Some(state) = prev {
            // 断点状态是 JSON：{"paths":[...]}（或旧格式首行为计数，容错忽略）。
            let paths = serde_json::from_str::<std::collections::BTreeSet<String>>(&state.state)
                .ok()
                .map(|set| set.into_iter().map(PathBuf::from).collect::<Vec<_>>());
            if let Some(paths) = paths {
                if !paths.is_empty() {
                    resumed_paths = Some(paths);
                    emit_progress(
                        &app,
                        &ScanProgress {
                            phase: ScanPhase::Resuming,
                            total: state.total_known as usize,
                            processed: state.processed as usize,
                            current_file: None,
                            skipped: 0,
                            errors: 0,
                        },
                    );
                }
            }
        }
    }

    // Phase 1: Collect all audio file paths（若命中断点则跳过遍历，直接复用）
    let resumed = resumed_paths.is_some();
    let audio_paths: Vec<PathBuf> = match resumed_paths {
        Some(paths) => {
            // 复用断点清单前先确认每个文件仍存在、仍是音频，剔除失效项。
            let live: Vec<PathBuf> = paths
                .into_iter()
                .take_while(|_| control.check().is_ok())
                .filter(|p| p.is_file() && is_audio_file(p))
                .collect();
            emit_progress(
                &app,
                &ScanProgress {
                    phase: ScanPhase::Collecting,
                    total: live.len(),
                    processed: 0,
                    current_file: None,
                    skipped: 0,
                    errors: 0,
                },
            );
            live
        }
        None => {
            emit_progress(
                &app,
                &ScanProgress {
                    phase: ScanPhase::Collecting,
                    total: 0,
                    processed: 0,
                    current_file: None,
                    skipped: 0,
                    errors: 0,
                },
            );

            let collected = collect_local_audio_paths(&options.directories, control)?;

            // 收集完成后立即落库一份断点：若后续阶段被中断，下次可从此复用。
            // 用 BTreeSet 序列化保证内容稳定、可去重。
            let path_set: std::collections::BTreeSet<String> = collected
                .iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect();
            if options.resume {
                if let Ok(serialized) = serde_json::to_string(&path_set) {
                    let conn = db.0.lock().map_err(|e| e.to_string())?;
                    let _ = db::save_resume(
                        &conn,
                        &source_key,
                        &serialized,
                        0,
                        path_set.len() as u64,
                    );
                }
            }
            collected
        }
    };

    control.check()?;
    let total_files = audio_paths.len();
    let inventory: HashSet<String> = audio_paths.iter().map(|path| path.to_string_lossy().into_owned()).collect();

    // Phase 2: Check which files need scanning (for incremental mode)
    let files_to_scan: Vec<PathBuf>;
    let mut skipped_count = 0;

    match options.mode {
        ScanMode::Incremental => {
            let existing = {
                let conn = db.0.lock().map_err(|err| err.to_string())?;
                db::songs::local_scan_inventory(&conn).map_err(|err| err.to_string())?
            };
            emit_progress(
                &app,
                &ScanProgress {
                    phase: ScanPhase::Checking,
                    total: total_files,
                    processed: 0,
                    current_file: None,
                    skipped: 0,
                    errors: 0,
                },
            );

            // Filter to only files that are new or modified
            files_to_scan = audio_paths
                .into_iter()
                .take_while(|_| control.check().is_ok())
                .filter(|path| {
                    let path_str = path.to_string_lossy().to_string();
                    let unchanged = existing.get(&path_str).is_some_and(|song| {
                        std::fs::metadata(path).ok().is_some_and(|metadata| {
                            let modified = metadata.modified().ok().and_then(|mtime| {
                                mtime.duration_since(std::time::UNIX_EPOCH).ok().map(|elapsed| elapsed.as_secs() as i64)
                            });
                            same_file_revision(song.modified, modified) && song.size == metadata.len() as i64
                        })
                    });
                    skipped_count += usize::from(unchanged);
                    !unchanged
                })
                .collect();
        }
        ScanMode::Full => {
            files_to_scan = audio_paths;
        }
    }

    control.check()?;
    let files_to_process = files_to_scan.len();

    // Phase 3: Read metadata in parallel
    emit_progress(
        &app,
        &ScanProgress {
            phase: ScanPhase::Scanning,
            total: files_to_process,
            processed: 0,
            current_file: None,
            skipped: skipped_count,
            errors: 0,
        },
    );

    let processed_count = Arc::new(AtomicUsize::new(0));
    let error_count = Arc::new(AtomicUsize::new(0));
    let cache_clone = cache.clone();
    let filtered = Mutex::new(HashSet::new());

    let songs: Vec<SongInput> = files_to_scan
        .par_iter()
        .filter_map(|path| {
            control.check().ok()?;
            let result = read_metadata_with_cover(path, &cache_clone, min_duration);
            let processed = processed_count.fetch_add(1, Ordering::Relaxed) + 1;

            // Emit progress every 50 files
            if processed % 50 == 0 || processed == files_to_process {
                let _ = app.emit(
                    "scan-progress",
                    ScanProgress {
                        phase: ScanPhase::Scanning,
                        total: files_to_process,
                        processed,
                        current_file: Some(path.to_string_lossy().to_string()),
                        skipped: skipped_count,
                        errors: error_count.load(Ordering::Relaxed),
                    },
                );
            }

            match result {
                Ok((song, cover_hash)) => {
                    // Skip short audio if configured
                    if min_duration > 0.0 && song.duration < min_duration {
                        filtered.lock().unwrap_or_else(|err| err.into_inner()).insert(song.file_path);
                        return None;
                    }

                    Some(SongInput {
                        id: song.id,
                        title: song.title,
                        artist: song.artist,
                        album: song.album,
                        duration: song.duration,
                        file_path: song.file_path,
                        file_size: song.file_size as i64,
                        is_hr: song.is_hr,
                        is_sq: song.is_sq,
                        cover_hash, // Store hash instead of base64
                        server_song_id: None,
                        stream_info: None,
                        file_modified: Some(song.file_modified),
                        format: song.format,
                        bit_depth: song.bit_depth,
                        sample_rate: song.sample_rate,
                        bitrate: song.bitrate,
                        channels: song.channels,
                        lyrics: None,
                        created_at: None,
                    })
                }
                Err(_) => {
                    error_count.fetch_add(1, Ordering::Relaxed);
                    None
                }
            }
        })
        .collect();

    control.check()?;
    let errors = error_count.load(Ordering::Relaxed);
    validate_local_roots(&options.directories)?;
    let can_remove = errors == 0
        && (!resumed || {
            let fresh = collect_local_audio_paths(&options.directories, control)?;
            fresh.iter().map(|path| path.to_string_lossy().into_owned()).collect::<HashSet<_>>() == inventory
        });

    // Phase 4: Save to database in batches
    emit_progress(
        &app,
        &ScanProgress {
            phase: ScanPhase::Saving,
            total: songs.len(),
            processed: 0,
            current_file: None,
            skipped: skipped_count,
            errors,
        },
    );

    let (added_count, updated_count, removed_count, total_songs) = {
        let mut conn = db.0.lock().map_err(|e| e.to_string())?;
        control.check()?;
        let current_inventory = db::songs::local_scan_inventory(&conn).map_err(|err| err.to_string())?;
        let updated_count = songs.iter().filter(|song| current_inventory.contains_key(&song.file_path)).count();
        let remove_ids = if can_remove {
            local_removals(&current_inventory, &songs, &inventory, &filtered.into_inner().unwrap_or_else(|err| err.into_inner()), &options)
        } else {
            Vec::new()
        };
        let removed_count = db::songs::apply_local_scan(&mut conn, &songs, &remove_ids, options.batch_size, |processed| {
            emit_progress(
                &app,
                &ScanProgress {
                    phase: ScanPhase::Saving,
                    total: songs.len(),
                    processed,
                    current_file: None,
                    skipped: skipped_count,
                    errors,
                },
            );
        }, control).map_err(|err| err.to_string())?;
        let total = db::songs::get_song_count_by_source(&conn, "local").map_err(|err| err.to_string())? as usize;
        (songs.len() - updated_count, updated_count, removed_count, total)
    };

    let duration_ms = start_time.elapsed().as_millis() as u64;

    // Phase 6: Complete
    emit_progress(
        &app,
        &ScanProgress {
            phase: ScanPhase::Complete,
            total: total_songs,
            processed: total_songs,
            current_file: None,
            skipped: skipped_count,
            errors,
        },
    );

    // 扫描成功完成：库已完整落库，清除断点（避免下次误认为上次未完成）。
    {
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        let _ = db::clear_resume(&conn, &source_key);
    }

    // Emit library-updated event
    let _ = app.emit("library-updated", ());

    Ok(ScanResult {
        total_songs,
        added: added_count,
        updated: updated_count,
        removed: removed_count,
        skipped: skipped_count,
        errors,
        stream_failures: Vec::new(),
        duration_ms,
    })
}

fn validate_local_roots(directories: &[String]) -> Result<(), String> {
    if directories.is_empty() {
        return Err("未配置可扫描的本地目录".into());
    }
    for directory in directories {
        std::fs::read_dir(directory)
            .map_err(|err| format!("无法访问音乐目录 {directory}: {err}"))?;
    }
    Ok(())
}

fn collect_local_audio_paths(directories: &[String], control: &ScanControl) -> Result<Vec<PathBuf>, String> {
    validate_local_roots(directories)?;
    let mut seen = HashSet::new();
    let mut paths = Vec::new();
    for directory in directories {
        for entry in WalkDir::new(directory).follow_links(true) {
            control.check()?;
            let entry = entry.map_err(|err| format!("音乐目录扫描未完成: {err}"))?;
            if entry.file_type().is_file() && is_audio_file(entry.path()) && seen.insert(entry.path().to_path_buf()) {
                paths.push(entry.into_path());
            }
        }
    }
    Ok(paths)
}

fn local_removals(
    existing: &HashMap<String, db::songs::LocalScanEntry>,
    scanned: &[SongInput],
    inventory: &HashSet<String>,
    filtered: &HashSet<String>,
    options: &LocalScanOptions,
) -> Vec<String> {
    let scanned_ids: HashSet<_> = scanned.iter().map(|song| song.id.as_str()).collect();
    let min_duration = options.min_duration.unwrap_or(0.0);
    existing.iter().filter(|(_, song)| !scanned_ids.contains(song.id.as_str()))
        .filter(|(file, song)| match options.mode {
            ScanMode::Full => true,
            ScanMode::Incremental => {
                let path = Path::new(file);
                (!inventory.contains(*file) && !options.directories.iter().any(|directory| path.starts_with(directory)))
                    || (inventory.contains(*file) && (filtered.contains(*file) || song.duration < min_duration))
                    || (!inventory.contains(*file) && matches!(path.try_exists(), Ok(false)))
            }
        })
        .map(|(_, song)| song.id.clone()).collect()
}

/// Scan stream servers to database
#[tauri::command]
pub async fn scan_stream_to_db(
    app: AppHandle,
    db: State<'_, DbState>,
    cover_cache: State<'_, CoverCacheState>,
    options: StreamScanOptions,
    scan_id: Option<String>,
) -> Result<ScanResult, String> {
    let control = app.state::<ManualScanState>().control(scan_id.as_deref())?;
    control.check()?;
    let start_time = Instant::now();

    emit_progress(
        &app,
        &ScanProgress {
            phase: ScanPhase::Collecting,
            total: 0,
            processed: 0,
            current_file: None,
            skipped: 0,
            errors: 0,
        },
    );

    // Get servers to scan
    let servers = {
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        let all_servers = db::servers::get_stream_servers(&conn).map_err(|e| e.to_string())?;

        if let Some(server_id) = &options.server_id {
            all_servers
                .into_iter()
                .filter(|s| &s.id == server_id && s.enabled)
                .collect::<Vec<_>>()
        } else {
            all_servers.into_iter().filter(|s| s.enabled).collect()
        }
    };

    if servers.is_empty() {
        return Ok(ScanResult {
            total_songs: 0,
            added: 0,
            updated: 0,
            removed: 0,
            skipped: 0,
            errors: 0,
            stream_failures: Vec::new(),
            duration_ms: start_time.elapsed().as_millis() as u64,
        });
    }

    let mut total_added = 0;
    let mut total_updated = 0;
    let mut total_removed = 0;
    let mut total_errors = 0;
    let mut stream_failures = Vec::new();

    for server in &servers {
        control.check()?;
        emit_progress(
            &app,
            &ScanProgress {
                phase: ScanPhase::Scanning,
                total: 0,
                processed: 0,
                current_file: Some(server.server_name.clone()),
                skipped: 0,
                errors: total_errors,
            },
        );

        // Build config for fetching（A6：经凭据后端解析，含明文回退）
        let config = {
            let conn = db.0.lock().map_err(|e| e.to_string())?;
            db::servers::load_resolved_stream_config(&conn, db.credential_store(), &server.id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("流媒体服务器不存在: {}", server.id))?
        };

        // WebDAV / AList 的大库 BFS 可能跑几十分钟，中断后要能接着走：
        let checkpoint = if config.is_webdav() || config.is_alist() {
            let root = app.path().app_cache_dir().map_err(|e| e.to_string())?;
            match crate::source::scan::checkpoint::begin(&root, &server.id) {
                Some(checkpoint) => Some(checkpoint),
                None => {
                    total_errors += 1;
                    stream_failures.push(format!("{}: 已有扫描任务正在运行", server.server_name));
                    continue;
                }
            }
        } else {
            None
        };

        // Incremental sync: existing metadata (title/artist/album/duration + modified) for WebDAV,
        // so unchanged files skip metadata probing and keep their stored tags.
        let existing_metadata = {
            let conn = db.0.lock().map_err(|e| e.to_string())?;
            db::songs::get_stream_metadata_by_source(&conn, "stream", Some(&server.id))
                .map_err(|e| e.to_string())?
        };
        let existing_modified: std::collections::HashMap<String, i64> = existing_metadata
            .values()
            .filter_map(db::songs::StreamSongMeta::known_remote_revision)
            .collect();

        // 先取出封面缓存 Arc 并释放锁，避免非 Send 的 MutexGuard 跨越 await
        let cache_arc = cover_cache.0.lock().map_err(|e| e.to_string())?.clone_arc();

        // WebDAV 扫描进度：把 (已处理, 总数) 转发为前端 scan-progress 事件
        let (progress_tx, progress_rx) = std::sync::mpsc::channel::<(usize, usize)>();
        let progress_app = app.clone();
        let progress_server_name = server.server_name.clone();
        let progress_task = tauri::async_runtime::spawn_blocking(move || {
            while let Ok((processed, total)) = progress_rx.recv() {
                let _ = progress_app.emit(
                    "scan-progress",
                    ScanProgress {
                        phase: ScanPhase::Scanning,
                        total,
                        processed,
                        current_file: Some(progress_server_name.clone()),
                        skipped: 0,
                        errors: 0,
                    },
                );
            }
        });

        // Fetch songs from server
        let fetched = crate::commands::streaming::fetch_stream_songs_internal(
            &config,
            Some(cache_arc.clone()),
            Some(&existing_modified),
            Some(progress_tx),
            options.read_tags.unwrap_or(false),
            checkpoint.clone(),
            control.clone(),
        )
        .await;
        let _ = progress_task.await;
        control.check()?;
        let stream_songs = match fetched {
            Ok(songs) => songs,
            Err(e) => {
                total_errors += 1;
                let failure = format!("{}: {}", server.server_name, e);
                log::warn!("Failed to fetch songs from {}", failure);
                stream_failures.push(failure);
                continue;
            }
        };

        // Preserve existing cached covers for this server.
        let existing_cover_hashes = {
            let conn = db.0.lock().map_err(|e| e.to_string())?;
            db::songs::get_cover_hashes_by_source(&conn, "stream", Some(&server.id))
                .map_err(|e| e.to_string())?
        };

        // Convert to SongInput
        // Note: Stream songs don't cache covers locally, they use server URLs
        let song_inputs: Vec<SongInput> = stream_songs
            .iter()
            .map(|s| {
                let id = format!("{}-{}", server.id, s.id);
                // 增量同步：文件未变化时复用库内已有标签（WebDAV 探测被跳过）
                let existing = existing_metadata
                    .get(&id)
                    .filter(|meta| s.duration <= 0.0 && same_file_revision(meta.file_modified, s.file_modified));
                let (title, artist, album, duration) = if let Some(meta) = existing {
                    (
                        meta.title.clone(),
                        meta.artist.clone(),
                        meta.album.clone(),
                        meta.duration,
                    )
                } else {
                    (s.title.clone(), s.artist.clone(), s.album.clone(), s.duration)
                };
                SongInput {
                    id: id.clone(),
                    title,
                    artist,
                    album,
                    duration,
                    file_path: String::new(),
                    file_size: s.file_size as i64,
                    is_hr: s.is_hr,
                    is_sq: s.is_sq,
                    cover_hash: existing_cover_hashes
                        .get(&id)
                        .cloned()
                        .or_else(|| s.cover_hash.clone()),
                    server_song_id: Some(s.id.clone()),
                    stream_info: Some(
                        serde_json::json!({
                            "type": "stream",
                            "serverId": server.id,
                            "serverType": server.server_type,
                            "songId": s.id,
                            "serverName": server.server_name,
                            "coverUrl": s.cover_url
                        })
                        .to_string(),
                    ),
                    file_modified: s.file_modified,
                    format: s.format.clone(),
                    bit_depth: s.bit_depth,
                    sample_rate: s.sample_rate,
                    bitrate: s.bitrate,
                    channels: s.channels,
                    lyrics: None,
                    created_at: s.created_at,
                }
            })
            .collect();

        // 扫描前已入库的 id 命中 → 更新；其余 → 新增。
        let updated_in_batch = song_inputs
            .iter()
            .filter(|s| existing_metadata.contains_key(&s.id))
            .count();
        let added_in_batch = song_inputs.len() - updated_in_batch;

        // Save to database
        let save_app = app.clone();
        let save_server_id = server.id.clone();
        let save_control = control.clone();
        let saved = tauri::async_runtime::spawn_blocking(move || {
            let db = save_app.state::<DbState>();
            let mut conn = db.0.lock().map_err(|err| err.to_string())?;
            save_control.check()?;
            db::songs::sync_stream_songs(&mut conn, &save_server_id, &song_inputs, &save_control)
                .map_err(|err| err.to_string())
        }).await.map_err(|err| err.to_string())?;
        match saved {
            Ok(removed) => total_removed += removed,
            Err(err) => {
                control.check()?;
                total_errors += 1;
                stream_failures.push(format!("{}: 曲库写入失败: {err}", server.server_name));
                continue;
            }
        }
        total_added += added_in_batch;
        total_updated += updated_in_batch;
        let _ = app.emit("library-updated", ());

        // 数据已落库，这份断点才真正失去意义（落库前崩溃仍可续扫）。
        if let Some(cp) = &checkpoint {
            cp.finish();
        }

        emit_progress(
            &app,
            &ScanProgress {
                phase: ScanPhase::Saving,
                total: stream_songs.len(),
                processed: stream_songs.len(),
                current_file: Some(server.server_name.clone()),
                skipped: 0,
                errors: total_errors,
            },
        );

        // 快速扫描后自动后台补全文件型来源（WebDAV / S3 等）的元数据（不阻塞扫描返回）
        if control.check().is_ok() && crate::source::supports(&config, crate::source::SourceCapabilities::BROWSE) {
            let backfill_app = app.clone();
            let backfill_server_id = server.id.clone();
            let backfill_control = control.clone();
            let _ = tauri::async_runtime::spawn(async move {
                let db_state = backfill_app.state::<DbState>();
                let cover_state = backfill_app.state::<CoverCacheState>();
                match crate::commands::streaming::backfill_metadata(
                    backfill_app.clone(),
                    db_state,
                    cover_state,
                    backfill_server_id,
                    backfill_control,
                )
                .await
                {
                    Ok(n) => log::info!("[WebDAV] 后台补全标签 {n} 首"),
                    Err(e) if e == "scan_cancelled" => {},
                    Err(e) => log::warn!("[WebDAV] 后台补全标签失败: {e}"),
                }
            });
        }
    }

    // Get final count
    control.check()?;
    let total_songs = {
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        db::songs::get_song_count_by_source(&conn, "stream").map_err(|e| e.to_string())? as usize
    };

    let duration_ms = start_time.elapsed().as_millis() as u64;

    emit_progress(
        &app,
        &ScanProgress {
            phase: ScanPhase::Complete,
            total: total_songs,
            processed: total_songs,
            current_file: None,
            skipped: 0,
            errors: total_errors,
        },
    );

    // Emit library-updated event
    let _ = app.emit("library-updated", ());

    Ok(ScanResult {
        total_songs,
        added: total_added,
        updated: total_updated,
        removed: total_removed,
        skipped: 0,
        errors: total_errors,
        stream_failures,
        duration_ms,
    })
}

fn same_file_revision(previous: Option<i64>, current: Option<i64>) -> bool {
    previous.is_some() && previous == current
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_scan_root_does_not_produce_an_empty_inventory() {
        let directory = std::env::temp_dir().join(format!("bayin-local-scan-{:032x}", rand::random::<u128>()));
        std::fs::create_dir(&directory).unwrap();
        let root = directory.to_string_lossy().into_owned();
        let control = ScanControl::default();
        assert!(collect_local_audio_paths(&[root.clone()], &control).unwrap().is_empty());
        let missing = directory.join("not-mounted").to_string_lossy().into_owned();
        assert!(collect_local_audio_paths(&[root.clone(), missing], &control).is_err());
        control.cancel();
        assert_eq!(collect_local_audio_paths(&[root], &control).unwrap_err(), "scan_cancelled");
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn unknown_mtime_does_not_suppress_updated_metadata() {
        assert!(!same_file_revision(None, None));
        assert!(!same_file_revision(Some(1), None));
        assert!(!same_file_revision(Some(1), Some(2)));
        assert!(same_file_revision(Some(1), Some(1)));
    }

    #[test]
    fn incremental_scan_reconciles_short_tracks_and_disabled_roots() {
        let root = Path::new("library");
        let short = root.join("short.flac").to_string_lossy().into_owned();
        let changed = root.join("changed.flac").to_string_lossy().into_owned();
        let kept = root.join("kept.flac").to_string_lossy().into_owned();
        let missing = root.join(format!("missing-{:032x}.flac", rand::random::<u128>())).to_string_lossy().into_owned();
        let existing = [
            (short.clone(), "short", 20.0), (changed.clone(), "changed", 100.0),
            (kept.clone(), "kept", 100.0), (missing, "missing", 100.0),
            ("disabled/track.flac".into(), "disabled", 100.0),
        ].into_iter().map(|(path, id, duration)| (path, db::songs::LocalScanEntry {
            id: id.into(), duration, size: 100, modified: Some(1),
        })).collect();
        let inventory = HashSet::from([short, changed.clone(), kept]);
        let filtered = HashSet::from([changed]);
        let options = LocalScanOptions {
            directories: vec!["library".into()], mode: ScanMode::Incremental,
            min_duration: Some(60.0), batch_size: 50, resume: false,
        };
        let removed: HashSet<_> = local_removals(&existing, &[], &inventory, &filtered, &options).into_iter().collect();
        assert_eq!(removed, HashSet::from(["short".into(), "changed".into(), "missing".into(), "disabled".into()]));
    }
}
