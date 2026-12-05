//! Stream server configuration database operations

use rusqlite::{params, Connection, OptionalExtension, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::db::creds_migrate::resolve_credential_pair;
use crate::models::{ServerType, StreamServerConfig};
use crate::source::creds::CredentialStore;

/// Database stream server record
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DbStreamServer {
    pub id: String,
    pub server_type: String,
    pub server_name: String,
    pub server_url: String,
    pub username: String,
    pub password: String,
    pub has_stored_password: bool,
    pub has_stored_access_token: bool,
    pub legacy_auth: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub music_folder_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    pub enabled: bool,
    pub created_at: i64,
}

impl DbStreamServer {
    /// 解析成可用于连接的配置。
    ///
    /// `server_type` 无法识别时返回 `None`：调用方**不得**回退到任何默认类型，
    /// 否则会凭空造出一个永远连不上的服务器。
    pub fn to_config(&self) -> Option<StreamServerConfig> {
        Some(StreamServerConfig {
            server_type: ServerType::from_db_str(&self.server_type)?,
            server_name: self.server_name.clone(),
            server_url: self.server_url.clone(),
            username: self.username.clone(),
            password: self.password.clone(),
            legacy_auth: self.legacy_auth,
            music_folder_id: self.music_folder_id.clone(),
            base_path: self.base_path.clone(),
            access_token: self.access_token.clone(),
            user_id: self.user_id.clone(),
        })
    }
}

/// Input data for saving a stream server
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamServerInput {
    pub server_type: String,
    pub server_name: String,
    pub server_url: String,
    pub username: String,
    pub password: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_auth: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub music_folder_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

/// Scan configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanConfig {
    pub id: Option<i64>,
    pub directories: Vec<String>,
    pub skip_short: bool,
    pub min_duration: f64,
    pub last_scan_at: Option<i64>,
}

/// Generate a server ID from URL and username
fn generate_server_id(server_url: &str, username: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(server_url.as_bytes());
    hasher.update(username.as_bytes());
    let result = hasher.finalize();
    format!("server-{:x}", result)[..32].to_string()
}

fn normalize_server_type(server_type: &str) -> String {
    if server_type.eq_ignore_ascii_case("opensubsonic") {
        "subsonic".to_string()
    } else {
        server_type.to_string()
    }
}

/// Save or update a stream server configuration
/// Returns the server ID
pub fn save_stream_server(
    conn: &Connection,
    store: &dyn CredentialStore,
    input: &StreamServerInput,
) -> std::result::Result<String, String> {
    let id = generate_server_id(&input.server_url, &input.username);
    let normalized_server_type = normalize_server_type(&input.server_type);
    let (old_password_ref, old_token_ref): (Option<String>, Option<String>) = conn
        .query_row(
            "SELECT credential_ref, oauth_ref FROM stream_servers WHERE id = ?1 AND server_type = ?2",
            params![id, normalized_server_type],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|err| err.to_string())?
        .unwrap_or_default();
    let mut staged = Vec::new();
    let result = (|| {
        let mut stage = |field: &str, previous: &Option<String>, secret: Option<&str>| {
            let Some(secret) = secret.filter(|secret| !secret.is_empty() && previous.is_some()) else {
                return Ok::<_, String>(previous.clone());
            };
            let key = format!("cred:{id}:{field}:{:032x}", rand::random::<u128>());
            staged.push(key.clone());
            store.set("bayin", &key, secret)?;
            Ok(Some(key))
        };
        let password_ref = stage("password", &old_password_ref, Some(&input.password))?;
        let token_ref = stage("access_token", &old_token_ref, input.access_token.as_deref())?;

        conn.execute(
        "INSERT INTO stream_servers
         (id, server_type, server_name, server_url, username, password,
          access_token, user_id, legacy_auth, music_folder_id, base_path, enabled, created_at,
          credential_ref, oauth_ref)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                 COALESCE(?9, (SELECT legacy_auth FROM stream_servers WHERE id = ?1), 0),
                 COALESCE(?10, (SELECT music_folder_id FROM stream_servers WHERE id = ?1), NULL),
                 COALESCE(?11, (SELECT base_path FROM stream_servers WHERE id = ?1), NULL),
                 COALESCE(?12, (SELECT enabled FROM stream_servers WHERE id = ?1), 1),
                 strftime('%s','now'), ?13, ?14)
         ON CONFLICT(id) DO UPDATE SET server_type = excluded.server_type,
          server_name = excluded.server_name, server_url = excluded.server_url,
          username = excluded.username, password = excluded.password, access_token = excluded.access_token,
          user_id = excluded.user_id, legacy_auth = excluded.legacy_auth,
          music_folder_id = excluded.music_folder_id, base_path = excluded.base_path,
          enabled = excluded.enabled, credential_ref = excluded.credential_ref, oauth_ref = excluded.oauth_ref",
        params![
            id,
            normalized_server_type,
            input.server_name,
            input.server_url,
            input.username,
            if password_ref.is_some() { "" } else { input.password.as_str() },
            if token_ref.is_some() { None } else { input.access_token.as_deref() },
            input.user_id,
            input.legacy_auth.map(|legacy_auth| if legacy_auth { 1 } else { 0 }),
            input.music_folder_id,
            input.base_path,
            input.enabled.map(|enabled| if enabled { 1 } else { 0 }),
            password_ref,
            token_ref,
        ],
    ).map_err(|err| err.to_string())?;
        Ok::<_, String>((password_ref, token_ref))
    })();
    let (password_ref, token_ref) = match result {
        Ok(refs) => refs,
        Err(err) => {
            for key in staged {
                let _ = store.delete("bayin", &key);
            }
            return Err(err);
        }
    };
    for (previous, current) in [(old_password_ref, password_ref), (old_token_ref, token_ref)] {
        if let Some(previous) = previous.filter(|key| Some(key) != current.as_ref()) {
            let _ = store.delete("bayin", &previous);
        }
    }

    Ok(id)
}

/// Get all stream servers
pub fn get_stream_servers(conn: &Connection) -> Result<Vec<DbStreamServer>> {
    let mut stmt = conn.prepare(
        "SELECT id, server_type, server_name, server_url, username, password,
                access_token, user_id, legacy_auth, music_folder_id, base_path, enabled, created_at,
                credential_ref IS NOT NULL, oauth_ref IS NOT NULL
         FROM stream_servers
         ORDER BY created_at",
    )?;

    let servers = stmt
        .query_map([], |row| {
            Ok(DbStreamServer {
                id: row.get(0)?,
                server_type: row.get(1)?,
                server_name: row.get(2)?,
                server_url: row.get(3)?,
                username: row.get(4)?,
                password: row.get(5)?,
                has_stored_password: row.get(13)?,
                has_stored_access_token: row.get(14)?,
                access_token: row.get(6)?,
                user_id: row.get(7)?,
                legacy_auth: row.get::<_, i32>(8)? != 0,
                music_folder_id: row.get(9)?,
                base_path: row.get(10)?,
                enabled: row.get::<_, i32>(11)? != 0,
                created_at: row.get(12)?,
            })
        })?
        .collect::<Result<Vec<_>>>()?;

    // 无法识别的 `server_type` 没有任何连接器可用（例如已下线的 `pan115` / `baidu`），
    // 直接跳过，不要让它们以某个默认类型的样子出现在前端列表里。
    Ok(servers
        .into_iter()
        .filter(|s| ServerType::from_db_str(&s.server_type).is_some())
        .collect())
}

/// Get a single stream server configuration by id.
pub fn get_stream_server_by_id(conn: &Connection, server_id: &str) -> Result<Option<DbStreamServer>> {
    let mut stmt = conn.prepare(
        "SELECT id, server_type, server_name, server_url, username, password,
                access_token, user_id, legacy_auth, music_folder_id, base_path, enabled, created_at,
                credential_ref IS NOT NULL, oauth_ref IS NOT NULL
         FROM stream_servers
         WHERE id = ?1
         LIMIT 1",
    )?;

    let row = stmt.query_row(params![server_id], |row| {
        Ok(DbStreamServer {
            id: row.get(0)?,
            server_type: row.get(1)?,
            server_name: row.get(2)?,
            server_url: row.get(3)?,
            username: row.get(4)?,
            password: row.get(5)?,
            has_stored_password: row.get(13)?,
            has_stored_access_token: row.get(14)?,
            access_token: row.get(6)?,
            user_id: row.get(7)?,
            legacy_auth: row.get::<_, i32>(8)? != 0,
            music_folder_id: row.get(9)?,
            base_path: row.get(10)?,
            enabled: row.get::<_, i32>(11)? != 0,
            created_at: row.get(12)?,
        })
    });

    match row {
        Ok(v) => Ok(Some(v)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e),
    }
}

/// 读取并解析一个服务器的「可用于连接」配置（A6 消费点统一入口）。
///
/// 迁移引擎会清空 DB 明文 `password` / `access_token` 并写入 `credential_ref` /
/// `oauth_ref` 引用键。这里先把引用键交给凭据后端取回明文；**未迁移或后端
/// 取回失败时回退 DB 明文**，保证老用户 / keyring 异常时连接不回退。
///
/// 这是所有凭据消费点（streaming / writeback / playlists / scan / playback_control）
/// 构造 `StreamServerConfig` 前都应经过的解析层。
pub fn load_resolved_stream_config(
    conn: &Connection,
    store: &dyn CredentialStore,
    server_id: &str,
) -> Result<Option<StreamServerConfig>> {
    let server = match get_stream_server_by_id(conn, server_id)? {
        Some(s) => s,
        None => return Ok(None),
    };

    let (credential_ref, oauth_ref): (Option<String>, Option<String>) = conn
        .query_row(
            "SELECT credential_ref, oauth_ref FROM stream_servers WHERE id = ?1",
            [server_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;

    let (password, access_token) = resolve_credential_pair(
        store,
        &server.password,
        credential_ref.as_deref(),
        server.access_token.clone(),
        oauth_ref.as_deref(),
    );

    let mut config = match server.to_config() {
        Some(config) => config,
        // 未知 server_type：没有连接器可用，等同于「不存在」。
        None => return Ok(None),
    };
    config.password = password;
    config.access_token = access_token;
    Ok(Some(config))
}

pub fn fill_saved_credentials(
    config: &mut StreamServerConfig,
    saved: StreamServerConfig,
) -> std::result::Result<(), String> {
    if config.server_url != saved.server_url
        || config.username != saved.username
        || normalize_server_type(config.server_type.as_str()) != normalize_server_type(saved.server_type.as_str())
    {
        return Err("已保存凭据仅适用于原服务器地址、账号和协议".into());
    }
    if config.password.is_empty() {
        config.password = saved.password;
    }
    if config.access_token.as_deref().is_none_or(str::is_empty) {
        config.access_token = saved.access_token;
        config.user_id = saved.user_id;
    }
    Ok(())
}

/// Delete a stream server and all associated songs
pub fn delete_stream_server(conn: &Connection, server_id: &str) -> Result<()> {
    // Delete associated songs first
    conn.execute("DELETE FROM songs WHERE server_id = ?1", [server_id])?;

    // Delete the server config
    conn.execute("DELETE FROM stream_servers WHERE id = ?1", [server_id])?;

    Ok(())
}

/// Delete all stream servers
pub fn clear_stream_servers(conn: &Connection) -> Result<()> {
    // Delete all stream songs
    conn.execute("DELETE FROM songs WHERE source_type = 'stream'", [])?;
    // Delete all server configs
    conn.execute("DELETE FROM stream_servers", [])?;
    Ok(())
}

/// Save scan configuration
pub fn save_scan_config(conn: &Connection, config: &ScanConfig) -> Result<()> {
    let directories_json =
        serde_json::to_string(&config.directories).unwrap_or_else(|_| "[]".to_string());

    // We keep only one scan config, so delete and insert
    conn.execute("DELETE FROM scan_configs", [])?;
    conn.execute(
        "INSERT INTO scan_configs (directories, skip_short, min_duration, last_scan_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![
            directories_json,
            if config.skip_short { 1 } else { 0 },
            config.min_duration,
            config.last_scan_at,
        ],
    )?;

    Ok(())
}

/// Get scan configuration
pub fn get_scan_config(conn: &Connection) -> Result<Option<ScanConfig>> {
    let mut stmt = conn.prepare(
        "SELECT id, directories, skip_short, min_duration, last_scan_at
         FROM scan_configs
         LIMIT 1",
    )?;

    let config = stmt.query_row([], |row| {
        let id: i64 = row.get(0)?;
        let directories_json: String = row.get(1)?;
        let skip_short: i32 = row.get(2)?;
        let min_duration: f64 = row.get(3)?;
        let last_scan_at: Option<i64> = row.get(4)?;

        let directories: Vec<String> = serde_json::from_str(&directories_json).unwrap_or_default();

        Ok(ScanConfig {
            id: Some(id),
            directories,
            skip_short: skip_short != 0,
            min_duration,
            last_scan_at,
        })
    });

    match config {
        Ok(c) => Ok(Some(c)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Clear scan configuration
pub fn clear_scan_config(conn: &Connection) -> Result<()> {
    conn.execute("DELETE FROM scan_configs", [])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::init_db;
    use crate::source::creds::{credential_ref_key, FileCredentialStore};
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn tmp_store() -> FileCredentialStore {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "bayin-srvres-test-{}-{}",
            std::process::id(),
            n
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        FileCredentialStore::new(&dir)
    }

    /// 内存 DB + 迁移到最新 schema，插入一条流媒体服务器。
    fn db_with_server() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        init_db(&conn).unwrap();
        conn.execute(
            "INSERT INTO stream_servers (id, server_type, server_name, server_url, username,
                password, access_token, legacy_auth, enabled, created_at)
             VALUES ('srv-1','subsonic','S','http://x','u', 'plainpw', 'plaintok', 0, 1, 100)",
            [],
        )
        .unwrap();
        conn
    }

    /// A6：未迁移 → 直接用 DB 明文。
    #[test]
    fn unresolved_uses_plaintext() {
        let store = tmp_store();
        let conn = db_with_server();
        let config = load_resolved_stream_config(&conn, &store, "srv-1")
            .unwrap()
            .expect("server exists");
        assert_eq!(config.password, "plainpw");
        assert_eq!(config.access_token.as_deref(), Some("plaintok"));
    }

    /// A6：迁移后 → 从凭据后端取回（DB 明文被清空也不断连）。
    #[test]
    fn migrated_resolves_from_store() {
        let store = tmp_store();
        let pw_key = credential_ref_key("srv-1", "password");
        let oa_key = credential_ref_key("srv-1", "access_token");
        store.set("bayin", &pw_key, "k3yringpw").unwrap();
        store.set("bayin", &oa_key, "k3yringtok").unwrap();

        let conn = db_with_server();
        conn.execute(
            "UPDATE stream_servers SET password='', access_token='',
                credential_ref=?1, oauth_ref=?2 WHERE id='srv-1'",
            rusqlite::params![pw_key, oa_key],
        )
        .unwrap();

        let config = load_resolved_stream_config(&conn, &store, "srv-1")
            .unwrap()
            .expect("server exists");
        assert_eq!(config.password, "k3yringpw");
        assert_eq!(config.access_token.as_deref(), Some("k3yringtok"));
    }

    /// A6：迁移后但后端丢失（换机/被清）→ 回退明文，保证不断连。
    #[test]
    fn migrated_but_store_lost_falls_back_to_plaintext() {
        let store = tmp_store();
        let pw_key = credential_ref_key("srv-1", "password");

        let conn = db_with_server();
        conn.execute(
            "UPDATE stream_servers SET credential_ref=?1 WHERE id='srv-1'",
            rusqlite::params![pw_key],
        )
        .unwrap();

        // 引用键存在但 store 无该键值 → 回退到 DB 明文。
        let config = load_resolved_stream_config(&conn, &store, "srv-1")
            .unwrap()
            .expect("server exists");
        assert_eq!(config.password, "plainpw");
    }

    #[test]
    fn editing_migrated_server_updates_secrets_without_restoring_plaintext() {
        let store = tmp_store();
        let conn = db_with_server();
        let mut input: StreamServerInput = serde_json::from_value(serde_json::json!({
            "serverType": "subsonic", "serverName": "Test", "serverUrl": "http://test",
            "username": "listener", "password": "initial", "accessToken": "initial-token"
        })).unwrap();
        let id = save_stream_server(&conn, &store, &input).unwrap();
        crate::db::creds_migrate::migrate_stream_server_credentials(&conn, &store).unwrap();
        input.password = "replacement".into();
        input.access_token = Some("replacement-token".into());
        conn.execute_batch("CREATE TRIGGER reject_edit BEFORE UPDATE ON stream_servers
            BEGIN SELECT RAISE(ABORT, 'test write failure'); END;").unwrap();
        assert!(save_stream_server(&conn, &store, &input).is_err());
        let config = load_resolved_stream_config(&conn, &store, &id).unwrap().unwrap();
        assert_eq!(config.password, "initial");
        assert_eq!(config.access_token.as_deref(), Some("initial-token"));

        conn.execute_batch("DROP TRIGGER reject_edit").unwrap();
        save_stream_server(&conn, &store, &input).unwrap();
        input.password.clear();
        input.access_token = None;
        save_stream_server(&conn, &store, &input).unwrap();
        let raw = get_stream_server_by_id(&conn, &id).unwrap().unwrap();
        assert!(raw.password.is_empty());
        assert!(raw.access_token.is_none());
        assert!(raw.has_stored_password);
        assert!(raw.has_stored_access_token);
        let resolved = load_resolved_stream_config(&conn, &store, &id).unwrap().unwrap();
        assert_eq!(resolved.password, "replacement");
        assert_eq!(resolved.access_token.as_deref(), Some("replacement-token"));

        let mut draft = raw.to_config().unwrap();
        fill_saved_credentials(&mut draft, resolved.clone()).unwrap();
        assert_eq!(draft.password, "replacement");
        assert_eq!(draft.access_token.as_deref(), Some("replacement-token"));
        draft.server_url = "http://different-server".into();
        draft.password.clear();
        assert!(fill_saved_credentials(&mut draft, resolved).is_err());
        assert!(draft.password.is_empty());
    }

    /// 已下线云盘类型（`pan115` 等）不能被兜底成 Navidrome。
    #[test]
    fn retired_cloud_type_is_not_coerced_to_navidrome() {
        let store = tmp_store();
        let conn = db_with_server();
        conn.execute(
            "INSERT INTO stream_servers (id, server_type, server_name, server_url, username,
                password, access_token, legacy_auth, enabled, created_at)
             VALUES ('srv-legacy','pan115','115','https://api.115.com','u','',NULL,0,1,101)",
            [],
        )
        .unwrap();

        // 列表里看不到它（没有连接器能服务这一行）。
        let servers = get_stream_servers(&conn).unwrap();
        assert!(servers.iter().any(|s| s.id == "srv-1"));
        assert!(servers.iter().all(|s| s.id != "srv-legacy"));

        // 也拿不到「可连接配置」，不会以别的类型混进去。
        assert!(load_resolved_stream_config(&conn, &store, "srv-legacy")
            .unwrap()
            .is_none());
    }
}
