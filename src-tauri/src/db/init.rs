//! Database initialization and migration

use rusqlite::{params, Connection, Result};
use serde_json::json;
use std::path::Path;

const CURRENT_SCHEMA_VERSION: i32 = 15;

/// Initialize the database with tables and indexes
pub fn init_db(conn: &Connection) -> Result<()> {
    // Create schema_version table first
    conn.execute(
        "CREATE TABLE IF NOT EXISTS schema_version (
            version INTEGER PRIMARY KEY
        )",
        [],
    )?;

    // Check current version
    let current_version: i32 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_version",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);

    if current_version < CURRENT_SCHEMA_VERSION {
        run_migrations(conn, current_version)?;
    }

    Ok(())
}

/// Run database migrations from current version to latest
fn run_migrations(conn: &Connection, from_version: i32) -> Result<()> {
    if from_version < 1 {
        migrate_v1(conn)?;
    }
    if from_version < 2 {
        migrate_v2(conn)?;
    }
    if from_version < 3 {
        migrate_v3(conn)?;
    }
    if from_version < 4 {
        migrate_v4(conn)?;
    }
    if from_version < 5 {
        migrate_v5(conn)?;
    }
    if from_version < 6 {
        migrate_v6(conn)?;
    }
    if from_version < 7 {
        migrate_v7(conn)?;
    }
    if from_version < 8 {
        migrate_v8(conn)?;
    }
    if from_version < 9 {
        migrate_v9(conn)?;
    }
    if from_version < 10 {
        migrate_v10(conn)?;
    }
    if from_version < 11 {
        migrate_v11(conn)?;
    }
    if from_version < 12 {
        migrate_v12(conn)?;
    }
    if from_version < 13 {
        migrate_v13(conn)?;
    }
    if from_version < 14 {
        migrate_v14(conn)?;
    }
    if from_version < 15 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE IF NOT EXISTS daily_mix_snapshots (
                 day INTEGER NOT NULL,
                 song_limit INTEGER NOT NULL,
                 song_ids TEXT NOT NULL,
                 PRIMARY KEY (day, song_limit)
             );
             INSERT INTO schema_version (version) VALUES (15);
             COMMIT;",
        )?;
    }

    Ok(())
}

/// Version 1: Initial schema
fn migrate_v1(conn: &Connection) -> Result<()> {
    // Songs table
    conn.execute(
        "CREATE TABLE IF NOT EXISTS songs (
            id              TEXT PRIMARY KEY,
            title           TEXT NOT NULL,
            artist          TEXT NOT NULL DEFAULT '未知艺术家',
            album           TEXT NOT NULL DEFAULT '未知专辑',
            duration        REAL NOT NULL DEFAULT 0.0,
            file_path       TEXT NOT NULL,
            file_size       INTEGER NOT NULL DEFAULT 0,
            is_hr           INTEGER DEFAULT 0,
            is_sq           INTEGER DEFAULT 0,
            cover_url       TEXT,
            source_type     TEXT NOT NULL DEFAULT 'local',
            server_id       TEXT,
            server_song_id  TEXT,
            stream_info     TEXT,
            file_modified   INTEGER,
            created_at      INTEGER NOT NULL DEFAULT (strftime('%s','now')),
            updated_at      INTEGER NOT NULL DEFAULT (strftime('%s','now'))
        )",
        [],
    )?;

    // Stream servers table
    conn.execute(
        "CREATE TABLE IF NOT EXISTS stream_servers (
            id              TEXT PRIMARY KEY,
            server_type     TEXT NOT NULL,
            server_name     TEXT NOT NULL,
            server_url      TEXT NOT NULL,
            username        TEXT NOT NULL,
            password        TEXT NOT NULL,
            access_token    TEXT,
            user_id         TEXT,
            enabled         INTEGER NOT NULL DEFAULT 1,
            created_at      INTEGER NOT NULL DEFAULT (strftime('%s','now'))
        )",
        [],
    )?;

    // Scan configs table
    conn.execute(
        "CREATE TABLE IF NOT EXISTS scan_configs (
            id              INTEGER PRIMARY KEY AUTOINCREMENT,
            directories     TEXT NOT NULL,
            skip_short      INTEGER DEFAULT 1,
            min_duration    REAL DEFAULT 60.0,
            last_scan_at    INTEGER
        )",
        [],
    )?;

    // Create indexes
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_songs_source ON songs(source_type)",
        [],
    )?;
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_songs_server ON songs(server_id)",
        [],
    )?;
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_songs_album ON songs(album)",
        [],
    )?;
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_songs_artist ON songs(artist)",
        [],
    )?;

    // Record version
    conn.execute("INSERT INTO schema_version (version) VALUES (?1)", [1])?;

    Ok(())
}

/// Version 2: Add cover_hash column for cached covers
fn migrate_v2(conn: &Connection) -> Result<()> {
    // Add cover_hash column to songs table
    conn.execute("ALTER TABLE songs ADD COLUMN cover_hash TEXT", [])?;

    // Create cover_cache table for tracking cached covers
    conn.execute(
        "CREATE TABLE IF NOT EXISTS cover_cache (
            hash            TEXT PRIMARY KEY,
            mid_path        TEXT,
            original_path   TEXT,
            file_size       INTEGER DEFAULT 0,
            created_at      INTEGER NOT NULL DEFAULT (strftime('%s','now'))
        )",
        [],
    )?;

    // Create index for cover_hash lookups
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_songs_cover_hash ON songs(cover_hash)",
        [],
    )?;

    // Record version
    conn.execute("INSERT INTO schema_version (version) VALUES (?1)", [2])?;

    Ok(())
}

/// Version 3: Add audio format columns (format, bit_depth, sample_rate, bitrate, channels)
fn migrate_v3(conn: &Connection) -> Result<()> {
    conn.execute("ALTER TABLE songs ADD COLUMN format TEXT", [])?;
    conn.execute("ALTER TABLE songs ADD COLUMN bit_depth INTEGER", [])?;
    conn.execute("ALTER TABLE songs ADD COLUMN sample_rate INTEGER", [])?;
    conn.execute("ALTER TABLE songs ADD COLUMN bitrate INTEGER", [])?;
    conn.execute("ALTER TABLE songs ADD COLUMN channels INTEGER", [])?;

    conn.execute("INSERT INTO schema_version (version) VALUES (?1)", [3])?;

    Ok(())
}

/// Version 4: Stream playlists cache (remote playlist index + items).
fn migrate_v4(conn: &Connection) -> Result<()> {
    // Playlist summaries fetched from remote servers.
    conn.execute(
        "CREATE TABLE IF NOT EXISTS stream_playlists (
            server_id       TEXT NOT NULL,
            playlist_id     TEXT NOT NULL,
            name            TEXT NOT NULL,
            song_count      INTEGER NOT NULL DEFAULT 0,
            kind            TEXT NOT NULL DEFAULT 'manual',
            updated_at      INTEGER,
            synced_at       INTEGER NOT NULL DEFAULT (strftime('%s','now')),
            PRIMARY KEY (server_id, playlist_id)
        )",
        [],
    )?;

    // Playlist items (song ids) fetched from remote servers.
    conn.execute(
        "CREATE TABLE IF NOT EXISTS stream_playlist_items (
            server_id       TEXT NOT NULL,
            playlist_id     TEXT NOT NULL,
            position        INTEGER NOT NULL,
            song_id         TEXT NOT NULL,
            synced_at       INTEGER NOT NULL DEFAULT (strftime('%s','now')),
            PRIMARY KEY (server_id, playlist_id, position)
        )",
        [],
    )?;

    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_stream_playlists_server ON stream_playlists(server_id)",
        [],
    )?;
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_stream_playlist_items_server_playlist ON stream_playlist_items(server_id, playlist_id)",
        [],
    )?;

    conn.execute("INSERT INTO schema_version (version) VALUES (?1)", [4])?;
    Ok(())
}

/// Version 5: Add legacy auth toggle for Subsonic-compatible servers.
fn migrate_v5(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(stream_servers)")?;
    let has_legacy_auth = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .filter_map(|row| row.ok())
        .any(|name| name == "legacy_auth");

    if !has_legacy_auth {
        conn.execute(
            "ALTER TABLE stream_servers ADD COLUMN legacy_auth INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }

    conn.execute("INSERT INTO schema_version (version) VALUES (?1)", [5])?;
    Ok(())
}

/// Version 6: Add optional Subsonic/OpenSubsonic music folder filter id.
fn migrate_v6(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(stream_servers)")?;
    let has_music_folder_id = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .filter_map(|row| row.ok())
        .any(|name| name == "music_folder_id");

    if !has_music_folder_id {
        conn.execute(
            "ALTER TABLE stream_servers ADD COLUMN music_folder_id TEXT",
            [],
        )?;
    }

    conn.execute("INSERT INTO schema_version (version) VALUES (?1)", [6])?;
    Ok(())
}

/// Version 7: Merge OpenSubsonic server type into Subsonic.
fn migrate_v7(conn: &Connection) -> Result<()> {
    conn.execute(
        "UPDATE stream_servers SET server_type = 'subsonic' WHERE server_type = 'opensubsonic'",
        [],
    )?;

    conn.execute("INSERT INTO schema_version (version) VALUES (?1)", [7])?;
    Ok(())
}

/// Version 8: Add play_count and last_played_at columns for play statistics.
fn migrate_v8(conn: &Connection) -> Result<()> {
    // Add play_count column to songs table
    conn.execute(
        "ALTER TABLE songs ADD COLUMN play_count INTEGER NOT NULL DEFAULT 0",
        [],
    )?;

    // Add last_played_at column to songs table
    conn.execute("ALTER TABLE songs ADD COLUMN last_played_at INTEGER", [])?;

    // Create index for play_count sorting
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_songs_play_count ON songs(play_count DESC)",
        [],
    )?;

    // Create index for last_played_at sorting
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_songs_last_played ON songs(last_played_at DESC)",
        [],
    )?;

    conn.execute("INSERT INTO schema_version (version) VALUES (?1)", [8])?;
    Ok(())
}

/// Version 9: Add liked_at column for favorite songs.
fn migrate_v9(conn: &Connection) -> Result<()> {
    conn.execute("ALTER TABLE songs ADD COLUMN liked_at INTEGER", [])?;

    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_songs_liked_at ON songs(liked_at DESC)",
        [],
    )?;

    conn.execute("INSERT INTO schema_version (version) VALUES (?1)", [9])?;
    Ok(())
}

/// Version 10: Remove duplicated credentials from stream song metadata.
fn migrate_v10(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT id, server_id, stream_info FROM songs WHERE source_type = 'stream'",
    )?;

    let rows: Vec<(String, Option<String>, Option<String>)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<Result<_>>()?;

    for (song_id, server_id, stream_info) in rows {
        let Some(server_id) = server_id else { continue };
        let Some(stream_info) = stream_info else { continue };

        if let Some(cleaned) = sanitize_stream_info(&server_id, &stream_info) {
            conn.execute(
                "UPDATE songs SET stream_info = ?1 WHERE id = ?2",
                params![cleaned, song_id],
            )?;
        }
    }

    conn.execute("INSERT INTO schema_version (version) VALUES (?1)", [10])?;
    Ok(())
}

/// Version 11: Add base_path column for WebDAV servers (initial mount directory).
fn migrate_v11(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(stream_servers)")?;
    let has_base_path = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .filter_map(|row| row.ok())
        .any(|name| name == "base_path");

    if !has_base_path {
        conn.execute("ALTER TABLE stream_servers ADD COLUMN base_path TEXT", [])?;
    }

    conn.execute("INSERT INTO schema_version (version) VALUES (?1)", [11])?;
    Ok(())
}

/// Version 12: Add lyrics column for stream song lyrics cache.
fn migrate_v12(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(songs)")?;
    let has_lyrics = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .filter_map(|row| row.ok())
        .any(|name| name == "lyrics");

    if !has_lyrics {
        conn.execute("ALTER TABLE songs ADD COLUMN lyrics TEXT", [])?;
    }

    conn.execute("INSERT INTO schema_version (version) VALUES (?1)", [12])?;
    Ok(())
}

/// Version 13: 统一能力层基础设施。
///
/// - `scan_resume`：断点恢复扫描状态（A4）
/// - `cache_config`：按需缓存容量配置（A5）
/// - `trusted_hosts`：可信 TLS/HTTP 主机白名单（A7）
/// - `stream_servers.credential_ref` / `oauth_ref`：OS Keychain 凭据引用（A6）
///
/// 说明：A6 的明文凭据迁移是运行时逻辑（需访问 OS keyring），不在本 migration 中搬移，
/// 只预留引用列。`password` / `access_token` 明文列保留，由凭据层按需写入 keyring 后清空。
fn migrate_v13(conn: &Connection) -> Result<()> {
    conn.execute(
        "CREATE TABLE IF NOT EXISTS scan_resume (
            source_key   TEXT PRIMARY KEY,
            state        TEXT NOT NULL,
            processed    INTEGER NOT NULL DEFAULT 0,
            total_known  INTEGER NOT NULL DEFAULT 0,
            started_at   INTEGER NOT NULL DEFAULT (strftime('%s','now')),
            updated_at   INTEGER NOT NULL DEFAULT (strftime('%s','now'))
        )",
        [],
    )?;

    // 幂等补列：早期 v13 草稿可能建出缺少 processed/total_known 的表。
    let add_col_if_missing = |conn: &Connection, table: &str, col: &str, ddl: &str| {
        let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let has = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .filter_map(|row| row.ok())
            .any(|name| name == col);
        if !has {
            conn.execute(ddl, [])?;
        }
        Ok::<(), rusqlite::Error>(())
    };
    add_col_if_missing(
        conn,
        "scan_resume",
        "processed",
        "ALTER TABLE scan_resume ADD COLUMN processed INTEGER NOT NULL DEFAULT 0",
    )?;
    add_col_if_missing(
        conn,
        "scan_resume",
        "total_known",
        "ALTER TABLE scan_resume ADD COLUMN total_known INTEGER NOT NULL DEFAULT 0",
    )?;

    conn.execute(
        "CREATE TABLE IF NOT EXISTS cache_config (
            id             INTEGER PRIMARY KEY CHECK (id = 1),
            max_bytes      INTEGER NOT NULL DEFAULT 2147483648,
            enabled        INTEGER NOT NULL DEFAULT 1
        )",
        [],
    )?;
    // 默认写入一行（id=1），保证只读查询有值可读。
    conn.execute(
        "INSERT OR IGNORE INTO cache_config (id, max_bytes, enabled) VALUES (1, 2147483648, 1)",
        [],
    )?;

    conn.execute(
        "CREATE TABLE IF NOT EXISTS trusted_hosts (
            host          TEXT PRIMARY KEY,
            allow_http    INTEGER NOT NULL DEFAULT 0,
            pinned_cert   TEXT,
            created_at    INTEGER NOT NULL DEFAULT (strftime('%s','now'))
        )",
        [],
    )?;

    // 凭据引用列（复用上方 add_col_if_missing，幂等：用 PRAGMA 判断，避免重复 ALTER）。
    add_col_if_missing(
        conn,
        "stream_servers",
        "credential_ref",
        "ALTER TABLE stream_servers ADD COLUMN credential_ref TEXT",
    )?;
    add_col_if_missing(
        conn,
        "stream_servers",
        "oauth_ref",
        "ALTER TABLE stream_servers ADD COLUMN oauth_ref TEXT",
    )?;

    conn.execute("INSERT INTO schema_version (version) VALUES (?1)", [13])?;
    Ok(())
}

/// Version 14: 清掉已下线云盘连接器留下的 server 行。
///
/// `pan115` / `pan123` / `baidu` / `aliyun` / `gdrive` 曾各自实现为独立连接器，
/// 后来统一改走 AList（WebDAV）。这些行的 `server_url` 指向各家 OpenAPI、
/// 凭据是各家令牌，对现存连接器毫无意义；留着只会成为读库时的未识别类型。
/// 这里连同它们的歌曲与歌单缓存一并删除。
fn migrate_v14(conn: &Connection) -> Result<()> {
    const LEGACY_SERVER_TYPES: [&str; 5] = ["pan115", "pan123", "baidu", "aliyun", "gdrive"];

    let stale_ids: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT id FROM stream_servers
             WHERE lower(trim(server_type)) IN (?1, ?2, ?3, ?4, ?5)",
        )?;
        let rows = stmt.query_map(
            params![
                LEGACY_SERVER_TYPES[0],
                LEGACY_SERVER_TYPES[1],
                LEGACY_SERVER_TYPES[2],
                LEGACY_SERVER_TYPES[3],
                LEGACY_SERVER_TYPES[4],
            ],
            |row| row.get(0),
        )?;
        rows.collect::<Result<Vec<String>>>()?
    };

    for id in stale_ids {
        conn.execute(
            "DELETE FROM stream_playlist_items WHERE server_id = ?1",
            [&id],
        )?;
        conn.execute("DELETE FROM stream_playlists WHERE server_id = ?1", [&id])?;
        conn.execute("DELETE FROM songs WHERE server_id = ?1", [&id])?;
        conn.execute("DELETE FROM stream_servers WHERE id = ?1", [&id])?;
    }

    conn.execute("INSERT INTO schema_version (version) VALUES (?1)", [14])?;
    Ok(())
}

/// Keep only non-sensitive stream metadata in `songs.stream_info`.
fn sanitize_stream_info(server_id: &str, raw: &str) -> Option<String> {
    let value = serde_json::from_str::<serde_json::Value>(raw).ok()?;
    if value.get("type")?.as_str()? != "stream" {
        return None;
    }

    let song_id = value.get("songId")?.as_str()?.to_string();
    let server_type = value
        .get("serverType")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let server_name = value
        .get("serverName")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let cover_url = value
        .get("coverUrl")
        .and_then(|v| v.as_str())
        .map(str::to_string);

    let mut cleaned = json!({
        "type": "stream",
        "serverId": server_id,
        "songId": song_id,
    });
    if let Some(server_type) = server_type {
        cleaned["serverType"] = json!(server_type);
    }
    if let Some(server_name) = server_name {
        cleaned["serverName"] = json!(server_name);
    }
    if let Some(cover_url) = cover_url {
        cleaned["coverUrl"] = json!(cover_url);
    }

    Some(cleaned.to_string())
}

/// Open or create a database at the given path
pub fn open_db(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path)?;

    // Enable foreign keys and WAL mode for better performance
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA cache_size = -64000;",
    )?;

    init_db(&conn)?;

    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::{init_db, migrate_v14, sanitize_stream_info};
    use rusqlite::{params, Connection};
    use serde_json::Value;

    /// 造一个「升级前」的库：结构已是最新，但版本号退回 13，并塞入遗留云盘行。
    fn legacy_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        init_db(&conn).unwrap();
        conn.execute("DELETE FROM schema_version WHERE version > 13", [])
            .unwrap();

        for (id, server_type) in [
            ("srv-pan115", "pan115"),
            ("srv-baidu", "baidu"),
            ("srv-dav", "webdav"),
        ] {
            conn.execute(
                "INSERT INTO stream_servers (id, server_type, server_name, server_url,
                    username, password, legacy_auth, enabled, created_at)
                 VALUES (?1, ?2, 'S', 'http://x', 'u', '', 0, 1, 100)",
                params![id, server_type],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO songs (id, title, file_path, source_type, server_id)
                 VALUES (?1, 'T', '/p', 'stream', ?2)",
                params![format!("{id}-song"), id],
            )
            .unwrap();
        }

        conn
    }

    #[test]
    fn migrate_v14_drops_retired_cloud_servers() {
        let conn = legacy_db();
        migrate_v14(&conn).unwrap();

        let remaining: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT server_type FROM stream_servers ORDER BY id")
                .unwrap();
            let rows = stmt.query_map([], |row| row.get(0)).unwrap();
            rows.collect::<rusqlite::Result<_>>().unwrap()
        };
        assert_eq!(remaining, vec!["webdav".to_string()]);

        // 遗留服务器的歌曲一并清掉，正常服务器的不受影响。
        let stray_songs: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM songs WHERE server_id IN ('srv-pan115','srv-baidu')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stray_songs, 0);
        let kept_songs: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM songs WHERE server_id = 'srv-dav'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(kept_songs, 1);

        let version: i32 = conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(version, 14);
    }

    #[test]
    fn sanitize_stream_info_strips_embedded_credentials() {
        let raw = r#"{
            "type": "stream",
            "serverType": "navidrome",
            "songId": "song-1",
            "serverName": "Navidrome",
            "coverUrl": "https://music.example/cover",
            "config": {
                "serverUrl": "https://music.example",
                "username": "user",
                "password": "secret",
                "accessToken": "token"
            }
        }"#;

        let cleaned = sanitize_stream_info("server-1", raw).expect("should sanitize");
        let value: Value = serde_json::from_str(&cleaned).expect("should be valid JSON");

        assert_eq!(value["type"], "stream");
        assert_eq!(value["serverId"], "server-1");
        assert_eq!(value["songId"], "song-1");
        assert_eq!(value["serverName"], "Navidrome");
        assert_eq!(value["coverUrl"], "https://music.example/cover");
        assert!(value.get("config").is_none());
        assert!(value.get("password").is_none());
        assert!(value.get("accessToken").is_none());
    }
}
