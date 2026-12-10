//! Song database operations

use rusqlite::{params, Connection, OptionalExtension, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct SongUserStats {
    pub play_count: i64,
    pub last_played_at: Option<i64>,
    pub liked_at: Option<i64>,
}

/// Database song record
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DbSong {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: f64,
    pub file_path: String,
    pub file_size: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_hr: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_sq: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover_hash: Option<String>,
    pub source_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_song_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_info: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_modified: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bit_depth: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channels: Option<u8>,
    #[serde(default)]
    pub play_count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_played_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub liked_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Input data for saving a song
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongInput {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: f64,
    pub file_path: String,
    #[serde(default)]
    pub file_size: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_hr: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_sq: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_song_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_info: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_modified: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bit_depth: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channels: Option<u8>,
    /// 歌词缓存（流媒体歌曲获取一次后入库，清库时清除）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lyrics: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<i64>,
}

/// Helper function to map a row to DbSong
fn row_to_db_song(row: &rusqlite::Row) -> rusqlite::Result<DbSong> {
    Ok(DbSong {
        id: row.get(0)?,
        title: row.get(1)?,
        artist: row.get(2)?,
        album: row.get(3)?,
        duration: row.get(4)?,
        file_path: row.get(5)?,
        file_size: row.get(6)?,
        is_hr: row.get::<_, Option<i32>>(7)?.map(|v| v != 0),
        is_sq: row.get::<_, Option<i32>>(8)?.map(|v| v != 0),
        cover_hash: row.get(9)?,
        source_type: row.get(10)?,
        server_id: row.get(11)?,
        server_song_id: row.get(12)?,
        stream_info: row.get(13)?,
        file_modified: row.get(14)?,
        format: row.get(15)?,
        bit_depth: row.get::<_, Option<u8>>(16)?,
        sample_rate: row.get::<_, Option<u32>>(17)?,
        bitrate: row.get::<_, Option<u32>>(18)?,
        channels: row.get::<_, Option<u8>>(19)?,
        play_count: row.get::<_, Option<i64>>(20)?.unwrap_or(0),
        last_played_at: row.get(21)?,
        liked_at: row.get(22)?,
        created_at: row.get(23)?,
        updated_at: row.get(24)?,
    })
}

const SELECT_COLUMNS: &str = "id, title, artist, album, duration, file_path, file_size,
        is_hr, is_sq, cover_hash, source_type, server_id, server_song_id,
        stream_info, file_modified, format, bit_depth, sample_rate, bitrate, channels,
        play_count, last_played_at, liked_at, created_at, updated_at";

/// Get all songs from the database (fast loading, no cover data)
pub struct LocalScanEntry {
    pub id: String,
    pub duration: f64,
    pub size: i64,
    pub modified: Option<i64>,
}

pub fn local_scan_inventory(conn: &Connection) -> Result<HashMap<String, LocalScanEntry>> {
    let mut stmt = conn.prepare("SELECT file_path, id, duration, file_size, file_modified FROM songs WHERE source_type = 'local'")?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, LocalScanEntry {
        id: row.get(1)?, duration: row.get(2)?, size: row.get(3)?, modified: row.get(4)?,
    })))?;
    rows.collect()
}

pub fn get_all_songs(conn: &Connection) -> Result<Vec<DbSong>> {
    let sql = format!(
        "SELECT {} FROM songs ORDER BY title COLLATE NOCASE",
        SELECT_COLUMNS
    );
    let mut stmt = conn.prepare(&sql)?;

    let songs = stmt
        .query_map([], row_to_db_song)?
        .collect::<Result<Vec<_>>>()?;

    Ok(songs)
}

/// Get recently played songs (ordered by last_played_at DESC)
pub fn get_recently_played(conn: &Connection, limit: u32) -> Result<Vec<DbSong>> {
    let sql = format!(
        "SELECT {} FROM songs WHERE last_played_at IS NOT NULL ORDER BY last_played_at DESC LIMIT ?1",
        SELECT_COLUMNS
    );
    let mut stmt = conn.prepare(&sql)?;

    let songs = stmt
        .query_map(params![limit], row_to_db_song)?
        .collect::<Result<Vec<_>>>()?;

    Ok(songs)
}

/// Get liked songs (ordered by liked_at DESC)
pub fn get_liked_songs(conn: &Connection, limit: u32) -> Result<Vec<DbSong>> {
    let sql = format!(
        "SELECT {} FROM songs WHERE liked_at IS NOT NULL ORDER BY liked_at DESC LIMIT ?1",
        SELECT_COLUMNS
    );
    let mut stmt = conn.prepare(&sql)?;

    let songs = stmt
        .query_map(params![limit], row_to_db_song)?
        .collect::<Result<Vec<_>>>()?;

    Ok(songs)
}

/// Set or clear liked state for a song.
pub fn set_song_liked(conn: &Connection, song_id: &str, liked: bool) -> Result<Option<i64>> {
    let liked_at = if liked {
        Some(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0),
        )
    } else {
        None
    };

    conn.execute(
        "UPDATE songs SET liked_at = ?1, updated_at = strftime('%s','now') WHERE id = ?2",
        params![liked_at, song_id],
    )?;

    Ok(liked_at)
}

/// Get most played songs (ordered by play_count DESC)
pub fn get_most_played(conn: &Connection, limit: u32) -> Result<Vec<DbSong>> {
    let sql = format!(
        "SELECT {} FROM songs WHERE play_count > 0 ORDER BY play_count DESC LIMIT ?1",
        SELECT_COLUMNS
    );
    let mut stmt = conn.prepare(&sql)?;

    let songs = stmt
        .query_map(params![limit], row_to_db_song)?
        .collect::<Result<Vec<_>>>()?;

    Ok(songs)
}

/// Increment play count and update last_played_at for a song.
pub fn record_play(conn: &Connection, song_id: &str) -> Result<()> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    conn.execute(
        "UPDATE songs SET play_count = play_count + 1, last_played_at = ?1, updated_at = ?1 WHERE id = ?2",
        params![now, song_id],
    )?;

    Ok(())
}

/// Clear recently played history while preserving play_count statistics.
pub fn clear_recently_played(conn: &Connection) -> Result<usize> {
    conn.execute(
        "UPDATE songs SET last_played_at = NULL, updated_at = strftime('%s','now') WHERE last_played_at IS NOT NULL",
        [],
    )
}

/// Get top played artists (GROUP BY artist)
pub fn get_top_artists(
    conn: &Connection,
    limit: u32,
) -> Result<Vec<(String, i64, i64, Option<String>, Option<String>)>> {
    let mut stmt = conn.prepare(
        "SELECT artist, COUNT(*) as song_count, SUM(play_count) as total_plays, 
         (SELECT cover_hash FROM songs s2 WHERE s2.artist = songs.artist AND s2.cover_hash IS NOT NULL LIMIT 1) as cover_hash,
         (SELECT stream_info FROM songs s3 WHERE s3.artist = songs.artist AND s3.stream_info IS NOT NULL LIMIT 1) as stream_info
         FROM songs 
         GROUP BY artist 
         ORDER BY total_plays DESC, song_count DESC
         LIMIT ?1"
    )?;

    let artists = stmt
        .query_map(params![limit], |row| {
            let stream_info: Option<String> = row.get(4)?;
            // Extract coverUrl from stream_info JSON
            let stream_cover_url = stream_info.and_then(|info| {
                serde_json::from_str::<serde_json::Value>(&info)
                    .ok()
                    .and_then(|v| v.get("coverUrl")?.as_str().map(|s| s.to_string()))
            });
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, Option<String>>(3)?,
                stream_cover_url,
            ))
        })?
        .collect::<Result<Vec<_>>>()?;

    Ok(artists)
}

/// Get newly added songs (recent N days, fallback to latest if not enough)
pub fn get_newly_added(conn: &Connection, days: i64, limit: u32) -> Result<Vec<DbSong>> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let cutoff = now - days * 86400;

    // First try to get songs within the time range
    let sql = format!(
        "SELECT {} FROM songs WHERE created_at >= ?1 ORDER BY created_at DESC LIMIT ?2",
        SELECT_COLUMNS
    );
    let mut stmt = conn.prepare(&sql)?;

    let songs = stmt
        .query_map(params![cutoff, limit], row_to_db_song)?
        .collect::<Result<Vec<_>>>()?;

    // If we got enough songs, return them
    if songs.len() >= limit as usize {
        return Ok(songs);
    }

    // Otherwise, fallback to the latest songs regardless of time
    let sql = format!(
        "SELECT {} FROM songs ORDER BY created_at DESC LIMIT ?1",
        SELECT_COLUMNS
    );
    let mut stmt = conn.prepare(&sql)?;

    let songs = stmt
        .query_map(params![limit], row_to_db_song)?
        .collect::<Result<Vec<_>>>()?;

    Ok(songs)
}

/// Get forgotten favorites (played before but not recently)
pub fn get_forgotten_favorites(conn: &Connection, days: i64, limit: u32) -> Result<Vec<DbSong>> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let cutoff = now - days * 86400;

    let sql = format!(
        "SELECT {} FROM songs WHERE play_count > 0 AND last_played_at IS NOT NULL AND last_played_at < ?1 ORDER BY last_played_at ASC LIMIT ?2",
        SELECT_COLUMNS
    );
    let mut stmt = conn.prepare(&sql)?;

    let songs = stmt
        .query_map(params![cutoff, limit], row_to_db_song)?
        .collect::<Result<Vec<_>>>()?;

    Ok(songs)
}

/// Get random discovery songs (low play count, random order)
pub fn get_discovery_songs(
    conn: &Connection,
    max_play_count: i64,
    limit: u32,
) -> Result<Vec<DbSong>> {
    let sql = format!(
        "SELECT {} FROM songs WHERE play_count <= ?1 ORDER BY RANDOM() LIMIT ?2",
        SELECT_COLUMNS
    );
    let mut stmt = conn.prepare(&sql)?;

    let songs = stmt
        .query_map(params![max_play_count, limit], row_to_db_song)?
        .collect::<Result<Vec<_>>>()?;

    Ok(songs)
}

pub fn get_daily_mix(conn: &Connection, day: i64, limit: u32) -> Result<Vec<DbSong>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let snapshot: Option<String> = conn.query_row(
        "SELECT song_ids FROM daily_mix_snapshots WHERE day = ?1 AND song_limit = ?2",
        params![day, limit],
        |row| row.get(0),
    ).optional()?;
    if let Some(ids) = snapshot.and_then(|snapshot| serde_json::from_str::<Vec<String>>(&snapshot).ok()) {
        let songs = daily_mix_songs(conn, &ids)?;
        if !songs.is_empty() && songs.len() == ids.len() {
            return Ok(songs);
        }
    }

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0);
    let ids = build_daily_mix(conn, day, now, limit as usize)?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let snapshot = serde_json::to_string(&ids)
        .map_err(|err| rusqlite::Error::ToSqlConversionFailure(Box::new(err)))?;
    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM daily_mix_snapshots WHERE day <> ?1", [day])?;
    tx.execute(
        "INSERT OR REPLACE INTO daily_mix_snapshots (day, song_limit, song_ids) VALUES (?1, ?2, ?3)",
        params![day, limit, snapshot],
    )?;
    let songs = daily_mix_songs(&tx, &ids)?;
    tx.commit()?;
    Ok(songs)
}

fn daily_mix_songs(conn: &Connection, ids: &[String]) -> Result<Vec<DbSong>> {
    let mut by_id = conn.prepare(&format!("SELECT {SELECT_COLUMNS} FROM songs WHERE id = ?1"))?;
    let mut songs = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(song) = by_id.query_row([id], row_to_db_song).optional()? {
            songs.push(song);
        }
    }
    Ok(songs)
}

fn build_daily_mix(conn: &Connection, day: i64, now: i64, limit: usize) -> Result<Vec<String>> {
    use std::hash::{DefaultHasher, Hash, Hasher};

    struct Candidate {
        id: String,
        artist: String,
        discovery: bool,
        rank: f64,
    }
    let mut stmt = conn.prepare(
        "SELECT id, artist, play_count, last_played_at, liked_at IS NOT NULL,
                COALESCE(is_hr, 0), COALESCE(is_sq, 0) FROM songs",
    )?;
    let mut candidates = stmt.query_map([], |row| {
        let id: String = row.get(0)?;
        let artist: String = row.get(1)?;
        let plays: i64 = row.get(2)?;
        let last_played: Option<i64> = row.get(3)?;
        let liked: bool = row.get(4)?;
        let hr: bool = row.get(5)?;
        let sq: bool = row.get(6)?;
        let mut hash = DefaultHasher::new();
        (day, &id).hash(&mut hash);
        let draw = ((hash.finish() >> 12) + 1) as f64 / ((1_u64 << 52) + 1) as f64;
        let recency = if last_played.is_some_and(|time| time >= now - 7 * 86400) { 0.35 } else { 1.0 };
        let weight = (1.0 + if liked { 2.0 } else { 0.0 }
            + if hr || sq { 0.25 } else { 0.0 }
            + (1.0 / (1.0 + plays.max(0) as f64))) * recency;
        Ok(Candidate {
            id, artist: artist.trim().to_lowercase(), discovery: plays <= 2,
            rank: -draw.ln() / weight,
        })
    })?.collect::<Result<Vec<_>>>()?;
    candidates.sort_unstable_by(|left, right| left.rank.total_cmp(&right.rank).then_with(|| left.id.cmp(&right.id)));

    let mut selected = HashSet::new();
    let mut artists = HashMap::new();
    let quota = (limit * 3 + 9) / 10;
    for (cap, discoveries_only, target) in [
        (1, true, quota), (2, true, quota), (usize::MAX, true, quota),
        (1, false, limit), (2, false, limit), (usize::MAX, false, limit),
    ] {
        for candidate in &candidates {
            if selected.len() >= target {
                break;
            }
            if selected.contains(candidate.id.as_str()) || (discoveries_only && !candidate.discovery) {
                continue;
            }
            let count = artists.entry(candidate.artist.as_str()).or_insert(0);
            if *count < cap {
                *count += 1;
                selected.insert(candidate.id.as_str());
            }
        }
    }
    Ok(candidates.iter().filter(|candidate| selected.contains(candidate.id.as_str())).map(|candidate| candidate.id.clone()).collect())
}

/// Save songs to database in batches (within a transaction)
pub fn save_songs(
    conn: &mut Connection,
    songs: &[SongInput],
    source_type: &str,
    server_id: Option<&str>,
) -> Result<usize> {
    let tx = conn.transaction()?;
    let saved = upsert_songs(&tx, songs, source_type, server_id)?;
    tx.commit()?;
    Ok(saved)
}

pub fn apply_local_scan(
    conn: &mut Connection,
    songs: &[SongInput],
    remove_ids: &[String],
    batch_size: usize,
    mut on_saved: impl FnMut(usize),
    control: &crate::source::scan::control::ScanControl,
) -> Result<usize> {
    let tx = conn.transaction()?;
    let mut removed = 0;
    {
        let mut delete = tx.prepare("DELETE FROM songs WHERE source_type = 'local' AND id = ?1")?;
        for id in remove_ids {
            control.check_db()?;
            removed += delete.execute([id])?;
        }
    }
    let mut saved = 0;
    for chunk in songs.chunks(batch_size.max(1)) {
        control.check_db()?;
        saved += upsert_songs(&tx, chunk, "local", None)?;
        on_saved(saved);
    }
    control.commit(tx)?;
    Ok(removed)
}

/// Apply a complete remote inventory, preserving user state on surviving rows.
pub fn sync_stream_songs(
    conn: &mut Connection,
    server_id: &str,
    songs: &[SongInput],
    control: &crate::source::scan::control::ScanControl,
) -> Result<usize> {
    let tx = conn.transaction()?;
    tx.execute("CREATE TEMP TABLE scanned_stream_ids (id TEXT PRIMARY KEY)", [])?;
    {
        let mut insert = tx.prepare("INSERT OR IGNORE INTO scanned_stream_ids (id) VALUES (?1)")?;
        for song in songs {
            control.check_db()?;
            insert.execute([&song.id])?;
        }
    }
    let removed = tx.execute(
        "DELETE FROM songs WHERE source_type = 'stream' AND server_id = ?1
         AND NOT EXISTS (SELECT 1 FROM scanned_stream_ids WHERE scanned_stream_ids.id = songs.id)",
        [server_id],
    )?;
    for chunk in songs.chunks(500) {
        control.check_db()?;
        upsert_songs(&tx, chunk, "stream", Some(server_id))?;
    }
    tx.execute("DROP TABLE scanned_stream_ids", [])?;
    control.commit(tx)?;
    Ok(removed)
}

fn upsert_songs(
    conn: &Connection,
    songs: &[SongInput],
    source_type: &str,
    server_id: Option<&str>,
) -> Result<usize> {
    let mut stmt = conn.prepare(
            "INSERT INTO songs
             (id, title, artist, album, duration, file_path, file_size,
              is_hr, is_sq, cover_hash, source_type, server_id, server_song_id,
              stream_info, file_modified, format, bit_depth, sample_rate, bitrate, channels,
              lyrics, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20,
                     ?21,
                     COALESCE(?22, strftime('%s','now')),
                     strftime('%s','now'))
             ON CONFLICT(id) DO UPDATE SET
              title = excluded.title,
              artist = excluded.artist,
              album = excluded.album,
              duration = excluded.duration,
              file_path = excluded.file_path,
              file_size = CASE WHEN excluded.source_type = 'stream' AND excluded.file_modified = songs.file_modified
                               THEN COALESCE(NULLIF(excluded.file_size, 0), songs.file_size) ELSE excluded.file_size END,
              is_hr = CASE WHEN excluded.source_type = 'stream' AND excluded.file_modified = songs.file_modified
                           THEN COALESCE(excluded.is_hr, songs.is_hr) ELSE excluded.is_hr END,
              is_sq = CASE WHEN excluded.source_type = 'stream' AND excluded.file_modified = songs.file_modified
                           THEN COALESCE(excluded.is_sq, songs.is_sq) ELSE excluded.is_sq END,
              cover_hash = excluded.cover_hash,
              source_type = excluded.source_type,
              server_id = excluded.server_id,
              server_song_id = excluded.server_song_id,
              stream_info = excluded.stream_info,
              file_modified = excluded.file_modified,
              format = CASE WHEN excluded.source_type = 'stream' AND excluded.file_modified = songs.file_modified
                                 AND excluded.sample_rate IS NULL AND excluded.channels IS NULL
                                 AND excluded.bitrate IS NULL AND excluded.bit_depth IS NULL
                            THEN COALESCE(songs.format, excluded.format) ELSE excluded.format END,
              bit_depth = CASE WHEN excluded.source_type = 'stream' AND excluded.file_modified = songs.file_modified
                               THEN COALESCE(excluded.bit_depth, songs.bit_depth) ELSE excluded.bit_depth END,
              sample_rate = CASE WHEN excluded.source_type = 'stream' AND excluded.file_modified = songs.file_modified
                                 THEN COALESCE(excluded.sample_rate, songs.sample_rate) ELSE excluded.sample_rate END,
              bitrate = CASE WHEN excluded.source_type = 'stream' AND excluded.file_modified = songs.file_modified
                             THEN COALESCE(excluded.bitrate, songs.bitrate) ELSE excluded.bitrate END,
              channels = CASE WHEN excluded.source_type = 'stream' AND excluded.file_modified = songs.file_modified
                              THEN COALESCE(excluded.channels, songs.channels) ELSE excluded.channels END,
              updated_at = excluded.updated_at"
            // 注意：lyrics 不在 DO UPDATE 列表里，重新扫描时保留已缓存的歌词
    )?;

    for song in songs {
        stmt.execute(params![
            song.id,
            song.title,
            song.artist,
            song.album,
            song.duration,
            song.file_path,
            song.file_size,
            song.is_hr.map(|value| if value { 1 } else { 0 }),
            song.is_sq.map(|value| if value { 1 } else { 0 }),
            song.cover_hash,
            source_type,
            server_id,
            song.server_song_id,
            song.stream_info,
            song.file_modified,
            song.format,
            song.bit_depth,
            song.sample_rate,
            song.bitrate,
            song.channels,
            song.lyrics,
            song.created_at,
        ])?;
    }
    Ok(songs.len())
}

/// Delete songs by source type (optionally filtered by server_id)
pub fn delete_songs_by_source(
    conn: &Connection,
    source_type: &str,
    server_id: Option<&str>,
) -> Result<usize> {
    let affected = if let Some(sid) = server_id {
        conn.execute(
            "DELETE FROM songs WHERE source_type = ?1 AND server_id = ?2",
            params![source_type, sid],
        )?
    } else {
        conn.execute(
            "DELETE FROM songs WHERE source_type = ?1",
            params![source_type],
        )?
    };

    Ok(affected)
}

/// Delete all songs
pub fn clear_all_songs(conn: &Connection) -> Result<usize> {
    let affected = conn.execute("DELETE FROM songs", [])?;
    Ok(affected)
}

/// 按 server_id + server_song_id 删除歌曲（WebDAV 远程文件删除时同步清理）
pub fn delete_songs_by_server_song_id(
    conn: &Connection,
    server_id: &str,
    server_song_id: &str,
) -> Result<usize> {
    conn.execute(
        "DELETE FROM songs WHERE server_id = ?1 AND server_song_id = ?2",
        params![server_id, server_song_id],
    )
}

/// 按 server_id + URL 前缀删除歌曲（WebDAV 删除整个文件夹时同步清理）
pub fn delete_songs_by_server_url_prefix(
    conn: &Connection,
    server_id: &str,
    prefix: &str,
) -> Result<usize> {
    conn.execute(
        "DELETE FROM songs WHERE server_id = ?1 AND server_song_id LIKE ?2 || '%'",
        params![server_id, prefix],
    )
}

/// 查询匹配 URL（或前缀）的 server_song_id 列表，用于删除前清理缓存
pub fn get_server_song_ids_by_url(
    conn: &Connection,
    server_id: &str,
    url: &str,
    prefix_match: bool,
) -> Result<Vec<String>> {
    let sql = if prefix_match {
        "SELECT server_song_id FROM songs WHERE server_id = ?1 AND server_song_id LIKE ?2 || '%'"
    } else {
        "SELECT server_song_id FROM songs WHERE server_id = ?1 AND server_song_id = ?2"
    };
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(params![server_id, url], |row| row.get::<_, String>(0))?;
    rows.collect::<Result<Vec<_>>>()
}

/// 按 server_id + server_song_id 回写播放时长（快速扫描的歌播放后补齐时长）
pub fn update_song_duration_by_server(
    conn: &Connection,
    server_id: &str,
    server_song_id: &str,
    duration: f64,
) -> Result<usize> {
    conn.execute(
        "UPDATE songs SET duration = ?3, updated_at = strftime('%s','now')
         WHERE server_id = ?1 AND server_song_id = ?2 AND ABS(duration - ?3) > 1",
        params![server_id, server_song_id, duration],
    )
}

/// 查询时长或音质信息缺失的流媒体歌曲及其扫描版本。
pub fn get_stream_songs_needing_tags(
    conn: &Connection,
    server_id: &str,
) -> Result<Vec<(String, String, Option<i64>)>> {
    let mut stmt = conn.prepare(
        "SELECT id, server_song_id, file_modified FROM songs
         WHERE server_id = ?1 AND server_song_id IS NOT NULL
           AND (duration <= 0 OR (sample_rate IS NULL AND channels IS NULL AND bitrate IS NULL AND bit_depth IS NULL))",
    )?;
    let rows = stmt.query_map(params![server_id], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })?;
    rows.collect::<Result<Vec<_>>>()
}

/// 仅为探测时的曲目版本补全缺失元数据。
pub fn update_song_tags(
    conn: &Connection,
    id: &str,
    song: &crate::models::ScannedSong,
    expected_modified: Option<i64>,
) -> Result<usize> {
    conn.execute(
        "UPDATE songs SET
            title = CASE WHEN duration <= 0 THEN ?2 ELSE title END,
            artist = CASE WHEN duration <= 0 THEN ?3 ELSE artist END,
            album = CASE WHEN duration <= 0 THEN ?4 ELSE album END,
            duration = CASE WHEN duration <= 0 THEN ?5 ELSE duration END,
            format = COALESCE(?6, format), bit_depth = COALESCE(?7, bit_depth),
            sample_rate = COALESCE(?8, sample_rate), bitrate = COALESCE(?9, bitrate),
            channels = COALESCE(?10, channels),
            cover_hash = COALESCE(?11, cover_hash),
            file_size = COALESCE(NULLIF(?12, 0), file_size),
            is_hr = COALESCE(?13, is_hr),
            is_sq = COALESCE(?14, is_sq),
            updated_at = strftime('%s','now')
         WHERE id = ?1 AND file_modified IS ?15
           AND (duration <= 0 OR (sample_rate IS NULL AND channels IS NULL AND bitrate IS NULL AND bit_depth IS NULL))",
        params![
            id,
            song.title,
            song.artist,
            song.album,
            song.duration,
            song.format,
            song.bit_depth.map(|d| d as i64),
            song.sample_rate.map(|s| s as i64),
            song.bitrate.map(|b| b as i64),
            song.channels.map(|c| c as i64),
            song.cover_hash,
            song.file_size as i64,
            song.is_hr,
            song.is_sq,
            expected_modified,
        ],
    )
}

/// 查询流媒体歌曲缓存的歌词
pub fn get_lyrics_by_song(
    conn: &Connection,
    server_id: &str,
    server_song_id: &str,
) -> Result<Option<String>> {
    conn.query_row(
        "SELECT lyrics FROM songs WHERE server_id = ?1 AND server_song_id = ?2 AND lyrics IS NOT NULL",
        params![server_id, server_song_id],
        |row| row.get::<_, Option<String>>(0),
    )
    .or_else(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => Ok(None),
        other => Err(other),
    })
}

/// 保存流媒体歌曲歌词缓存
pub fn save_lyrics(
    conn: &Connection,
    server_id: &str,
    server_song_id: &str,
    lyrics: &str,
) -> Result<usize> {
    conn.execute(
        "UPDATE songs SET lyrics = ?3, updated_at = strftime('%s','now')
         WHERE server_id = ?1 AND server_song_id = ?2",
        params![server_id, server_song_id, lyrics],
    )
}

/// 更新单个歌曲的远程 URL（WebDAV 重命名/移动文件时同步）
pub fn rename_server_song_id(
    conn: &Connection,
    server_id: &str,
    old_url: &str,
    new_url: &str,
) -> Result<usize> {
    conn.execute(
        "UPDATE songs SET server_song_id = ?3, updated_at = strftime('%s','now')
         WHERE server_id = ?1 AND server_song_id = ?2",
        params![server_id, old_url, new_url],
    )
}

/// 更新 URL 前缀（WebDAV 移动整个文件夹时同步）
pub fn rename_server_song_id_prefix(
    conn: &Connection,
    server_id: &str,
    old_prefix: &str,
    new_prefix: &str,
) -> Result<usize> {
    conn.execute(
        "UPDATE songs SET server_song_id = REPLACE(server_song_id, ?2, ?3), updated_at = strftime('%s','now')
         WHERE server_id = ?1 AND server_song_id LIKE ?2 || '%'",
        params![server_id, old_prefix, new_prefix],
    )
}

/// Get count of songs
pub fn get_song_count(conn: &Connection) -> Result<i64> {
    conn.query_row("SELECT COUNT(*) FROM songs", [], |row| row.get(0))
}

/// Get count of songs by source
pub fn get_song_count_by_source(conn: &Connection, source_type: &str) -> Result<i64> {
    conn.query_row(
        "SELECT COUNT(*) FROM songs WHERE source_type = ?1",
        [source_type],
        |row| row.get(0),
    )
}

/// Get existing `cover_hash` values for songs of a given source/server.
///
/// This is used to preserve cached covers across re-scans (e.g. streaming libraries),
/// even if we delete-and-reinsert songs for that source.
pub fn get_cover_hashes_by_source(
    conn: &Connection,
    source_type: &str,
    server_id: Option<&str>,
) -> Result<HashMap<String, String>> {
    let mut map = HashMap::new();

    if let Some(sid) = server_id {
        let mut stmt = conn.prepare(
            "SELECT id, cover_hash FROM songs
             WHERE source_type = ?1 AND server_id = ?2 AND cover_hash IS NOT NULL",
        )?;
        let rows = stmt.query_map(params![source_type, sid], |row| {
            let id: String = row.get(0)?;
            let hash: String = row.get(1)?;
            Ok((id, hash))
        })?;

        for row in rows {
            let (id, hash) = row?;
            map.insert(id, hash);
        }
    } else {
        let mut stmt = conn.prepare(
            "SELECT id, cover_hash FROM songs
             WHERE source_type = ?1 AND cover_hash IS NOT NULL",
        )?;
        let rows = stmt.query_map(params![source_type], |row| {
            let id: String = row.get(0)?;
            let hash: String = row.get(1)?;
            Ok((id, hash))
        })?;

        for row in rows {
            let (id, hash) = row?;
            map.insert(id, hash);
        }
    }

    Ok(map)
}

/// Get existing `created_at` values for songs of a given source/server.
///
/// This is used to preserve "date added" across re-scans when we delete-and-reinsert
/// streaming libraries (so new songs sort after old ones).
/// Stream song metadata used for incremental sync
#[derive(Debug, Clone)]
pub struct StreamSongMeta {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: f64,
    pub file_modified: Option<i64>,
    pub server_song_id: Option<String>,
}

impl StreamSongMeta {
    pub fn known_remote_revision(&self) -> Option<(String, i64)> {
        if self.duration <= 0.0 {
            return None;
        }
        Some((self.server_song_id.clone()?, self.file_modified?))
    }
}

/// Load existing stream song metadata by song id (used to skip unchanged files).
pub fn get_stream_metadata_by_source(
    conn: &Connection,
    source_type: &str,
    server_id: Option<&str>,
) -> Result<HashMap<String, StreamSongMeta>> {
    let mut map = HashMap::new();

    if let Some(sid) = server_id {
        let mut stmt = conn.prepare(
            "SELECT id, title, artist, album, duration, file_modified, server_song_id FROM songs
             WHERE source_type = ?1 AND server_id = ?2",
        )?;
        let rows = stmt.query_map(params![source_type, sid], |row| {
            Ok((
                row.get::<_, String>(0)?,
                StreamSongMeta {
                    title: row.get(1)?,
                    artist: row.get(2)?,
                    album: row.get(3)?,
                    duration: row.get(4)?,
                    file_modified: row.get(5)?,
                    server_song_id: row.get(6)?,
                },
            ))
        })?;

        for row in rows {
            let (id, meta) = row?;
            map.insert(id, meta);
        }
    }

    Ok(map)
}

pub fn get_created_ats_by_source(
    conn: &Connection,
    source_type: &str,
    server_id: Option<&str>,
) -> Result<HashMap<String, i64>> {
    let mut map = HashMap::new();

    if let Some(sid) = server_id {
        let mut stmt = conn.prepare(
            "SELECT id, created_at FROM songs
             WHERE source_type = ?1 AND server_id = ?2",
        )?;
        let rows = stmt.query_map(params![source_type, sid], |row| {
            let id: String = row.get(0)?;
            let created_at: i64 = row.get(1)?;
            Ok((id, created_at))
        })?;

        for row in rows {
            let (id, created_at) = row?;
            map.insert(id, created_at);
        }
    } else {
        let mut stmt = conn.prepare(
            "SELECT id, created_at FROM songs
             WHERE source_type = ?1",
        )?;
        let rows = stmt.query_map(params![source_type], |row| {
            let id: String = row.get(0)?;
            let created_at: i64 = row.get(1)?;
            Ok((id, created_at))
        })?;

        for row in rows {
            let (id, created_at) = row?;
            map.insert(id, created_at);
        }
    }

    Ok(map)
}

/// Get user-owned song state that should survive delete-and-reinsert scans.
pub fn get_user_stats_by_source(
    conn: &Connection,
    source_type: &str,
    server_id: Option<&str>,
) -> Result<HashMap<String, SongUserStats>> {
    let mut map = HashMap::new();

    if let Some(sid) = server_id {
        let mut stmt = conn.prepare(
            "SELECT id, play_count, last_played_at, liked_at FROM songs
             WHERE source_type = ?1 AND server_id = ?2",
        )?;
        let rows = stmt.query_map(params![source_type, sid], |row| {
            let id: String = row.get(0)?;
            Ok((id, SongUserStats {
                play_count: row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                last_played_at: row.get(2)?,
                liked_at: row.get(3)?,
            }))
        })?;

        for row in rows {
            let (id, stats) = row?;
            map.insert(id, stats);
        }
    } else {
        let mut stmt = conn.prepare(
            "SELECT id, play_count, last_played_at, liked_at FROM songs
             WHERE source_type = ?1",
        )?;
        let rows = stmt.query_map(params![source_type], |row| {
            let id: String = row.get(0)?;
            Ok((id, SongUserStats {
                play_count: row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                last_played_at: row.get(2)?,
                liked_at: row.get(3)?,
            }))
        })?;

        for row in rows {
            let (id, stats) = row?;
            map.insert(id, stats);
        }
    }

    Ok(map)
}

pub fn restore_user_stats(conn: &mut Connection, stats: &HashMap<String, SongUserStats>) -> Result<usize> {
    let tx = conn.transaction()?;
    let mut affected = 0;

    {
        let mut stmt = tx.prepare(
            "UPDATE songs
             SET play_count = ?1, last_played_at = ?2, liked_at = ?3
             WHERE id = ?4",
        )?;

        for (id, item) in stats {
            affected += stmt.execute(params![
                item.play_count,
                item.last_played_at,
                item.liked_at,
                id,
            ])?;
        }
    }

    tx.commit()?;
    Ok(affected)
}

/// Update a song's cover hash (reference into CoverCache).
///
/// Currently used by Android system media integration for lazy cover caching.
#[cfg(target_os = "android")]
pub fn update_song_cover_hash(conn: &Connection, song_id: &str, cover_hash: &str) -> Result<usize> {
    conn.execute(
        "UPDATE songs SET cover_hash = ?1, updated_at = strftime('%s','now') WHERE id = ?2",
        params![cover_hash, song_id],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str, title: &str) -> SongInput {
        serde_json::from_value(serde_json::json!({
            "id": id, "title": title, "artist": "Artist", "album": "Album", "duration": 1,
            "filePath": "", "createdAt": 100
        })).unwrap()
    }

    #[test]
    fn daily_mix_is_stable_and_balances_artists_and_new_tracks() {
        let mut conn = Connection::open_in_memory().unwrap();
        crate::db::init_db(&conn).unwrap();
        let mut inputs = Vec::new();
        for artist in 0..16 {
            for track in 0..4 {
                let mut input = song(&format!("{artist}-{track}"), "Test song");
                input.artist = format!("Artist {artist}");
                inputs.push(input);
            }
        }
        save_songs(&mut conn, &inputs, "local", None).unwrap();
        conn.execute("UPDATE songs SET play_count = 30 WHERE id NOT LIKE '%-0'", []).unwrap();
        let ids = |songs: &[DbSong]| songs.iter().map(|song| song.id.clone()).collect::<Vec<_>>();
        let first = get_daily_mix(&conn, 100, 10).unwrap();
        assert_eq!(first.len(), 10);
        assert_eq!(first.iter().map(|song| &song.artist).collect::<HashSet<_>>().len(), 10);
        assert!(first.iter().filter(|song| song.play_count <= 2).count() >= 3);
        for track in &first {
            record_play(&conn, &track.id).unwrap();
        }
        assert_eq!(ids(&get_daily_mix(&conn, 100, 10).unwrap()), ids(&first));
        conn.execute("DELETE FROM songs WHERE id = ?1", [&first[0].id]).unwrap();
        let repaired = get_daily_mix(&conn, 100, 10).unwrap();
        assert_eq!(repaired.len(), 10);
        assert!(!ids(&repaired).contains(&first[0].id));
        assert_ne!(ids(&get_daily_mix(&conn, 101, 10).unwrap()), ids(&repaired));
    }

    #[test]
    fn local_scan_rolls_back_removals_and_all_batches_on_failure() {
        let mut conn = Connection::open_in_memory().unwrap();
        crate::db::init_db(&conn).unwrap();
        save_songs(&mut conn, &[song("keep", "old"), song("remove", "old")], "local", None).unwrap();
        set_song_liked(&conn, "keep", true).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER reject_local_song BEFORE INSERT ON songs WHEN NEW.id = 'bad'
             BEGIN SELECT RAISE(ABORT, 'test write failure'); END;"
        ).unwrap();

        let remove_ids = ["remove".to_string()];
        let control = Default::default();
        assert!(apply_local_scan(&mut conn, &[song("keep", "new"), song("bad", "bad")], &remove_ids, 1, |_| {}, &control).is_err());
        assert_eq!(get_song_count(&conn).unwrap(), 2);
        assert_eq!(get_liked_songs(&conn, 10).unwrap()[0].title, "old");

        assert_eq!(apply_local_scan(&mut conn, &[song("keep", "new")], &remove_ids, 0, |_| {}, &control).unwrap(), 1);
        assert_eq!(get_liked_songs(&conn, 10).unwrap()[0].title, "new");
    }

    #[test]
    fn complete_sync_is_atomic_and_preserves_user_state() {
        let mut conn = Connection::open_in_memory().unwrap();
        crate::db::init_db(&conn).unwrap();
        let control = Default::default();
        sync_stream_songs(&mut conn, "server", &[song("keep", "old"), song("gone", "gone")], &control).unwrap();
        sync_stream_songs(&mut conn, "other", &[song("other-song", "other")], &control).unwrap();
        set_song_liked(&conn, "keep", true).unwrap();
        record_play(&conn, "keep").unwrap();
        conn.execute_batch(
            "CREATE TRIGGER reject_track BEFORE INSERT ON songs WHEN NEW.id = 'bad'
             BEGIN SELECT RAISE(ABORT, 'test write failure'); END;"
        ).unwrap();
        assert!(sync_stream_songs(&mut conn, "server", &[song("keep", "new"), song("bad", "bad")], &control).is_err());
        let songs = get_stream_metadata_by_source(&conn, "stream", Some("server")).unwrap();
        assert_eq!(songs["keep"].title, "old");
        assert!(songs.contains_key("gone"));

        let mut updated = song("keep", "new");
        updated.created_at = Some(200);
        assert_eq!(sync_stream_songs(&mut conn, "server", &[updated], &control).unwrap(), 1);
        let favorites = get_liked_songs(&conn, 10).unwrap();
        assert_eq!(favorites[0].title, "new");
        assert_eq!(favorites[0].play_count, 1);
        assert_eq!(favorites[0].created_at, 100);
        assert_eq!(sync_stream_songs(&mut conn, "server", &[], &control).unwrap(), 1);
        assert_eq!(get_song_count(&conn).unwrap(), 1);
    }

    #[test]
    fn cancelled_scan_rolls_back_pending_changes() {
        let mut conn = Connection::open_in_memory().unwrap();
        crate::db::init_db(&conn).unwrap();
        save_songs(&mut conn, &[song("local", "old"), song("remove", "old")], "local", None).unwrap();
        let control = crate::source::scan::control::ScanControl::default();
        let result = apply_local_scan(&mut conn, &[song("local", "new")], &["remove".into()], 1, |_| control.cancel(), &control);
        assert!(result.is_err());
        assert_eq!(get_song_count(&conn).unwrap(), 2);
        assert!(get_all_songs(&conn).unwrap().iter().all(|song| song.title == "old"));

        sync_stream_songs(&mut conn, "server", &[song("remote", "remote")], &Default::default()).unwrap();
        set_song_liked(&conn, "remote", true).unwrap();
        assert!(sync_stream_songs(&mut conn, "server", &[], &control).is_err());
        assert_eq!(get_liked_songs(&conn, 10).unwrap()[0].id, "remote");
    }

    #[test]
    fn quick_rescan_keeps_audio_properties_only_for_the_same_revision() {
        let mut conn = Connection::open_in_memory().unwrap();
        crate::db::init_db(&conn).unwrap();
        let control = Default::default();
        let mut detailed = song("server-track", "Tagged title");
        detailed.file_modified = Some(10);
        detailed.server_song_id = Some("track".into());
        detailed.file_size = 1000;
        detailed.is_hr = Some(true);
        detailed.is_sq = Some(true);
        detailed.format = Some("flac".into());
        detailed.bit_depth = Some(24);
        detailed.sample_rate = Some(96000);
        detailed.bitrate = Some(2000);
        detailed.channels = Some(2);
        sync_stream_songs(&mut conn, "server", &[detailed], &control).unwrap();
        let mut quick = song("server-track", "Filename");
        quick.file_modified = Some(10);
        quick.server_song_id = Some("track".into());
        quick.format = Some("bin".into());
        sync_stream_songs(&mut conn, "server", &[quick.clone()], &control).unwrap();
        let stored = get_all_songs(&conn).unwrap().pop().unwrap();
        assert_eq!(stored.file_size, 1000);
        assert_eq!((stored.is_hr, stored.is_sq), (Some(true), Some(true)));
        assert_eq!(stored.format.as_deref(), Some("flac"));
        assert_eq!((stored.bit_depth, stored.sample_rate, stored.bitrate, stored.channels), (Some(24), Some(96000), Some(2000), Some(2)));
        let metadata = get_stream_metadata_by_source(&conn, "stream", Some("server")).unwrap();
        assert_eq!(metadata["server-track"].known_remote_revision(), Some(("track".into(), 10)));

        quick.file_modified = Some(11);
        quick.duration = 0.0;
        sync_stream_songs(&mut conn, "server", &[quick], &control).unwrap();
        let stored = get_all_songs(&conn).unwrap().pop().unwrap();
        assert_eq!((stored.file_size, stored.is_hr, stored.sample_rate), (0, None, None));
        assert_eq!(get_stream_songs_needing_tags(&conn, "server").unwrap(), vec![("server-track".into(), "track".into(), Some(11))]);
    }
}
