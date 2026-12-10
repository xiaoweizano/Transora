//! 本地存储：SQLite（rusqlite bundled）。
//!
//! 迁移机制（03 架构约束：配置与数据库必须有迁移机制）：
//! - `schema_migrations` 表记录已应用版本；
//! - 迁移按版本号顺序、事务内执行、幂等（已应用则跳过）；
//! - 破坏性迁移必须提供回滚说明（写入迁移注释）。

use rusqlite::Connection;

use crate::error::Result;

/// 单个迁移：版本号 + 名称 + SQL（多条语句以 `;` 分隔，事务内执行）。
struct Migration {
    version: i64,
    name: &'static str,
    sql: &'static str,
}

/// 全部迁移（按版本升序）。新迁移只能追加，不得修改历史条目。
const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "设备与传输历史基础表",
        sql: r#"
            CREATE TABLE devices (
                device_id TEXT PRIMARY KEY,        -- EndpointId (z-base-32)
                display_name TEXT NOT NULL,
                platform TEXT,
                trusted INTEGER NOT NULL DEFAULT 0,
                last_seen_at TEXT,
                added_at TEXT NOT NULL DEFAULT (datetime('now'))
            );

            CREATE TABLE transfers (
                task_id TEXT PRIMARY KEY,          -- 任务 ID
                direction TEXT NOT NULL CHECK (direction IN ('send','recv')),
                remote_device_id TEXT,
                remote_display_name TEXT,          -- 冗余展示名（设备可被删除）
                file_count INTEGER NOT NULL,
                total_bytes INTEGER NOT NULL,
                verified INTEGER,                  -- NULL=未完成, 0=校验失败, 1=成功
                status TEXT NOT NULL,              -- pending/connecting/active/verifying/done/failed/cancelled
                error_kind TEXT,
                error_message TEXT,                -- 不记录文件名/路径（日志脱敏约束）
                connection_type TEXT,              -- lan_direct / p2p / relay
                started_at TEXT,
                finished_at TEXT
            );

            CREATE TABLE transfer_files (
                task_id TEXT NOT NULL REFERENCES transfers(task_id) ON DELETE CASCADE,
                file_index INTEGER NOT NULL,
                name TEXT NOT NULL,                -- 相对名；脱敏约束仅适用于日志/错误，本地库由用户持有
                size INTEGER NOT NULL,
                sha256 TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'pending',
                PRIMARY KEY (task_id, file_index)
            );

            CREATE INDEX idx_transfers_status ON transfers(status);
            CREATE INDEX idx_transfers_started ON transfers(started_at DESC);
        "#,
    },
    Migration {
        version: 2,
        name: "本地配置表",
        sql: r#"
            CREATE TABLE settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL                -- JSON 编码
            );
        "#,
    },
    Migration {
        version: 3,
        name: "发送路径（跨会话重试）",
        // 发送任务记录源文件绝对路径，用于重试/续传（仅写入 send 方向；
        // 本地库由用户持有，符合 05 隐私边界：不写入日志、不上传）
        sql: r#"
            ALTER TABLE transfer_files ADD COLUMN source_path TEXT;
        "#,
    },
    Migration {
        version: 4,
        name: "设备别名与收藏（V1.5）",
        sql: r#"
            ALTER TABLE devices ADD COLUMN alias TEXT;
            ALTER TABLE devices ADD COLUMN favorite INTEGER NOT NULL DEFAULT 0;
        "#,
    },
    Migration {
        version: 5,
        name: "设备组（V1.5）",
        sql: r#"
            CREATE TABLE device_groups (
                group_id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                created_at TEXT NOT NULL DEFAULT (datetime('now'))
            );
            CREATE TABLE device_group_members (
                group_id TEXT NOT NULL REFERENCES device_groups(group_id) ON DELETE CASCADE,
                device_id TEXT NOT NULL REFERENCES devices(device_id) ON DELETE CASCADE,
                PRIMARY KEY (group_id, device_id)
            );
            CREATE INDEX idx_group_members_device ON device_group_members(device_id);
        "#,
    },
];

/// 打开数据库并应用迁移。
pub fn open(path: impl AsRef<std::path::Path>) -> Result<Connection> {
    let conn = Connection::open(path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    migrate(&conn)?;
    Ok(conn)
}

/// 应用全部未执行迁移。每个迁移一个事务，失败即中断（不留半套 schema）。
pub fn migrate(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            applied_at TEXT NOT NULL DEFAULT (datetime('now'))
        );",
    )?;
    let current: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |r| r.get(0),
        )
        .map_err(crate::error::TransoraError::Db)?;

    for m in MIGRATIONS {
        if m.version <= current {
            continue;
        }
        // 迁移事务：SQL + 记录版本原子提交
        conn.execute_batch(&format!(
            "BEGIN; {} INSERT INTO schema_migrations (version, name) VALUES ({}, '{}'); COMMIT;",
            m.sql, m.version, m.name
        ))?;
        tracing::info!(version = m.version, name = m.name, "数据库迁移已应用");
    }
    Ok(())
}

/// 当前 schema 版本（测试与升级检查用）。
pub fn current_version(conn: &Connection) -> Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |r| r.get(0),
    )
    .map_err(crate::error::TransoraError::Db)
}

/// 设备表 CRUD（connectivity 模块使用）。
pub mod devices {
    use rusqlite::{params, Connection};

    use crate::error::Result;

    /// 本地记录的设备（发现过的或配对过的）。
    #[derive(Debug, Clone, serde::Serialize)]
    pub struct Device {
        pub device_id: String,
        pub display_name: String,
        pub platform: Option<String>,
        pub trusted: bool,
        pub last_seen_at: Option<String>,
        /// 用户别名（优先于 display_name 展示）
        pub alias: Option<String>,
        pub favorite: bool,
    }

    /// 插入或更新设备（发现时 upsert，不覆盖信任状态）。
    pub fn upsert(
        conn: &Connection,
        device_id: &str,
        display_name: &str,
        platform: &str,
    ) -> Result<()> {
        conn.execute(
            "INSERT INTO devices (device_id, display_name, platform, trusted, last_seen_at)
             VALUES (?1, ?2, ?3, 0, datetime('now'))
             ON CONFLICT(device_id) DO UPDATE SET
                display_name = excluded.display_name,
                platform = excluded.platform,
                last_seen_at = datetime('now')",
            params![device_id, display_name, platform],
        )
        .map_err(crate::error::TransoraError::Db)?;
        Ok(())
    }

    /// 设置设备别名（None/空 清除）。
    pub fn set_alias(conn: &Connection, device_id: &str, alias: Option<&str>) -> Result<bool> {
        let n = conn
            .execute(
                "UPDATE devices SET alias = ?2 WHERE device_id = ?1",
                params![device_id, alias.filter(|a| !a.trim().is_empty())],
            )
            .map_err(crate::error::TransoraError::Db)?;
        Ok(n > 0)
    }

    /// 设置收藏状态。
    pub fn set_favorite(conn: &Connection, device_id: &str, favorite: bool) -> Result<bool> {
        let n = conn
            .execute(
                "UPDATE devices SET favorite = ?2 WHERE device_id = ?1",
                params![device_id, favorite as i64],
            )
            .map_err(crate::error::TransoraError::Db)?;
        Ok(n > 0)
    }

    /// 设置信任状态（配对成功 / 撤销）。
    pub fn set_trusted(conn: &Connection, device_id: &str, trusted: bool) -> Result<bool> {
        let n = conn
            .execute(
                "UPDATE devices SET trusted = ?2 WHERE device_id = ?1",
                params![device_id, trusted as i64],
            )
            .map_err(crate::error::TransoraError::Db)?;
        Ok(n > 0)
    }

    /// 删除设备（撤销并清除记录）。
    pub fn remove(conn: &Connection, device_id: &str) -> Result<bool> {
        let n = conn
            .execute(
                "DELETE FROM devices WHERE device_id = ?1",
                params![device_id],
            )
            .map_err(crate::error::TransoraError::Db)?;
        Ok(n > 0)
    }

    /// 列出全部设备（按最近联系排序）。
    pub fn list(conn: &Connection) -> Result<Vec<Device>> {
        let mut stmt = conn
            .prepare(
                "SELECT device_id, display_name, platform, trusted, last_seen_at,
                        alias, favorite
                 FROM devices ORDER BY favorite DESC, last_seen_at DESC",
            )
            .map_err(crate::error::TransoraError::Db)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(Device {
                    device_id: r.get(0)?,
                    display_name: r.get(1)?,
                    platform: r.get(2)?,
                    trusted: r.get::<_, i64>(3)? != 0,
                    last_seen_at: r.get(4)?,
                    alias: r.get(5)?,
                    favorite: r.get::<_, i64>(6)? != 0,
                })
            })
            .map_err(crate::error::TransoraError::Db)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(crate::error::TransoraError::Db)?);
        }
        Ok(out)
    }

    /// 列出全部可信设备 ID（启动时加载进允许列表）。
    pub fn trusted_ids(conn: &Connection) -> Result<Vec<String>> {
        let mut stmt = conn
            .prepare("SELECT device_id FROM devices WHERE trusted = 1")
            .map_err(crate::error::TransoraError::Db)?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(crate::error::TransoraError::Db)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(crate::error::TransoraError::Db)?);
        }
        Ok(out)
    }
}

/// 设备组（V1.5）：本地分组，便于批量选择目标。
pub mod groups {
    use rusqlite::{params, Connection};

    use crate::error::{Result, TransoraError};

    #[derive(Debug, Clone, serde::Serialize)]
    pub struct Group {
        pub group_id: String,
        pub name: String,
        pub device_ids: Vec<String>,
    }

    /// 创建组（返回新组 ID）。
    pub fn create(conn: &Connection, name: &str) -> Result<String> {
        use rand::Rng;
        let group_id = hex::encode(rand::rng().random::<[u8; 8]>());
        conn.execute(
            "INSERT INTO device_groups (group_id, name) VALUES (?1, ?2)",
            params![group_id, name],
        )
        .map_err(TransoraError::Db)?;
        Ok(group_id)
    }

    pub fn rename(conn: &Connection, group_id: &str, name: &str) -> Result<bool> {
        let n = conn
            .execute(
                "UPDATE device_groups SET name = ?2 WHERE group_id = ?1",
                params![group_id, name],
            )
            .map_err(TransoraError::Db)?;
        Ok(n > 0)
    }

    pub fn delete(conn: &Connection, group_id: &str) -> Result<bool> {
        let n = conn
            .execute(
                "DELETE FROM device_groups WHERE group_id = ?1",
                params![group_id],
            )
            .map_err(TransoraError::Db)?;
        Ok(n > 0)
    }

    pub fn add_device(conn: &Connection, group_id: &str, device_id: &str) -> Result<bool> {
        conn.execute(
            "INSERT OR IGNORE INTO device_group_members (group_id, device_id) VALUES (?1, ?2)",
            params![group_id, device_id],
        )
        .map_err(TransoraError::Db)?;
        Ok(true)
    }

    pub fn remove_device(conn: &Connection, group_id: &str, device_id: &str) -> Result<bool> {
        let n = conn
            .execute(
                "DELETE FROM device_group_members WHERE group_id = ?1 AND device_id = ?2",
                params![group_id, device_id],
            )
            .map_err(TransoraError::Db)?;
        Ok(n > 0)
    }

    /// 全部组（含成员设备 ID）。
    pub fn list(conn: &Connection) -> Result<Vec<Group>> {
        let mut stmt = conn
            .prepare("SELECT group_id, name FROM device_groups ORDER BY created_at ASC")
            .map_err(TransoraError::Db)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(TransoraError::Db)?;
        let mut out = Vec::new();
        for row in rows {
            let (group_id, name) = row.map_err(TransoraError::Db)?;
            let mut mstmt = conn
                .prepare(
                    "SELECT device_id FROM device_group_members WHERE group_id = ?1 ORDER BY device_id",
                )
                .map_err(TransoraError::Db)?;
            let ids = mstmt
                .query_map(params![group_id], |r| r.get::<_, String>(0))
                .map_err(TransoraError::Db)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(TransoraError::Db)?;
            out.push(Group {
                group_id,
                name,
                device_ids: ids,
            });
        }
        Ok(out)
    }
}

/// 传输任务历史记录（transfers / transfer_files 表）。
pub mod transfers {
    use rusqlite::{params, Connection};

    use crate::error::{Result, TransoraError};

    /// 单文件记录（manifest 投影）。
    #[derive(Debug, Clone)]
    pub struct FileRecord {
        pub name: String,
        pub size: u64,
        pub sha256: String,
        /// 发送方向：源文件绝对路径（重试/续传用；接收方向为 None）
        pub source_path: Option<String>,
    }

    /// 任务开始时插入记录（status=active）。
    pub fn record_task(
        conn: &Connection,
        task_id: &str,
        direction: &str, // send | recv
        remote_device_id: &str,
        remote_display_name: &str,
        files: &[FileRecord],
    ) -> Result<()> {
        let total: u64 = files.iter().map(|f| f.size).sum();
        conn.execute(
            "INSERT INTO transfers
                (task_id, direction, remote_device_id, remote_display_name, file_count, total_bytes, status, started_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'active', datetime('now'))",
            params![task_id, direction, remote_device_id, remote_display_name, files.len() as i64, total as i64],
        )
        .map_err(TransoraError::Db)?;
        for (i, f) in files.iter().enumerate() {
            conn.execute(
                "INSERT INTO transfer_files (task_id, file_index, name, size, sha256, status, source_path)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'active', ?6)",
                params![task_id, i as i64, f.name, f.size as i64, f.sha256, f.source_path],
            )
            .map_err(TransoraError::Db)?;
        }
        Ok(())
    }

    /// 任务结束：写结果。错误信息只存错误种类与用户可见消息，不写文件名/路径（脱敏约束）。
    pub fn finish_task(
        conn: &Connection,
        task_id: &str,
        verified: bool,
        error: Option<&crate::error::TransoraError>,
        connection_type: &str,
    ) -> Result<()> {
        let (status, error_kind, error_message): (&str, Option<String>, Option<String>) =
            match error {
                Some(e) => ("failed", Some(e.kind().to_string()), Some(e.to_string())),
                None => {
                    if verified {
                        ("done", None, None)
                    } else {
                        (
                            "failed",
                            Some("integrity".into()),
                            Some("完整性校验失败".into()),
                        )
                    }
                }
            };
        let tx = conn.unchecked_transaction().map_err(TransoraError::Db)?;
        tx.execute(
            "UPDATE transfers
             SET verified = ?2, status = ?3, error_kind = ?4, error_message = ?5,
                 connection_type = ?6, finished_at = datetime('now')
             WHERE task_id = ?1",
            params![
                task_id,
                verified as i64,
                status,
                error_kind,
                error_message,
                connection_type
            ],
        )
        .map_err(TransoraError::Db)?;
        tx.execute(
            "UPDATE transfer_files SET status = ?2 WHERE task_id = ?1",
            params![task_id, if verified { "done" } else { "failed" }],
        )
        .map_err(TransoraError::Db)?;
        tx.commit().map_err(TransoraError::Db)?;
        Ok(())
    }

    /// 最近任务（历史列表，时间倒序）。
    pub fn list_recent(conn: &Connection, limit: usize) -> Result<Vec<serde_json::Value>> {
        let mut stmt = conn
            .prepare(
                "SELECT task_id, direction, remote_display_name, file_count, total_bytes,
                        verified, status, error_kind, connection_type, started_at, finished_at
                 FROM transfers ORDER BY started_at DESC LIMIT ?1",
            )
            .map_err(TransoraError::Db)?;
        let rows = stmt
            .query_map(params![limit as i64], |r| {
                Ok(serde_json::json!({
                    "task_id": r.get::<_, String>(0)?,
                    "direction": r.get::<_, String>(1)?,
                    "remote": r.get::<_, String>(2)?,
                    "file_count": r.get::<_, i64>(3)?,
                    "total_bytes": r.get::<_, i64>(4)?,
                    "verified": r.get::<_, Option<i64>>(5)?,
                    "status": r.get::<_, String>(6)?,
                    "error_kind": r.get::<_, Option<String>>(7)?,
                    "connection_type": r.get::<_, Option<String>>(8)?,
                    "started_at": r.get::<_, Option<String>>(9)?,
                    "finished_at": r.get::<_, Option<String>>(10)?,
                }))
            })
            .map_err(TransoraError::Db)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(TransoraError::Db)?);
        }
        Ok(out)
    }

    /// 清空全部传输历史（transfer_files 级联删除）。
    pub fn clear_all(conn: &Connection) -> Result<usize> {
        let n = conn
            .execute("DELETE FROM transfers", [])
            .map_err(TransoraError::Db)?;
        Ok(n)
    }

    /// 导出全部历史为 JSON 数组字符串（含文件明细；本地库由用户持有）。
    pub fn export_json(conn: &Connection) -> Result<String> {
        let mut stmt = conn
            .prepare(
                "SELECT task_id, direction, remote_display_name, file_count, total_bytes,
                        verified, status, error_kind, connection_type, started_at, finished_at
                 FROM transfers ORDER BY started_at ASC",
            )
            .map_err(TransoraError::Db)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(serde_json::json!({
                    "task_id": r.get::<_, String>(0)?,
                    "direction": r.get::<_, String>(1)?,
                    "remote": r.get::<_, String>(2)?,
                    "file_count": r.get::<_, i64>(3)?,
                    "total_bytes": r.get::<_, i64>(4)?,
                    "verified": r.get::<_, Option<i64>>(5)?,
                    "status": r.get::<_, String>(6)?,
                    "error_kind": r.get::<_, Option<String>>(7)?,
                    "connection_type": r.get::<_, Option<String>>(8)?,
                    "started_at": r.get::<_, Option<String>>(9)?,
                    "finished_at": r.get::<_, Option<String>>(10)?,
                }))
            })
            .map_err(TransoraError::Db)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(TransoraError::Db)?);
        }
        Ok(serde_json::to_string_pretty(&out).unwrap_or_else(|_| "[]".into()))
    }

    /// 取发送任务记录的源路径（跨会话重试用；去重保序）。
    pub fn retry_paths(conn: &Connection, task_id: &str) -> Result<Vec<String>> {
        let mut stmt = conn
            .prepare(
                "SELECT DISTINCT source_path FROM transfer_files
                 WHERE task_id = ?1 AND source_path IS NOT NULL ORDER BY file_index",
            )
            .map_err(TransoraError::Db)?;
        let rows = stmt
            .query_map(params![task_id], |r| r.get::<_, String>(0))
            .map_err(TransoraError::Db)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(TransoraError::Db)?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_db_migrates_to_latest() {
        let conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        assert_eq!(
            current_version(&conn).unwrap(),
            MIGRATIONS.last().unwrap().version
        );
        // 关键表存在（业务表为空，迁移记录表有 2 行）
        for table in ["devices", "transfers", "transfer_files", "settings"] {
            let n: i64 = conn
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(n, 0, "{table} 应为空表");
        }
        let migrations: i64 = conn
            .query_row("SELECT count(*) FROM schema_migrations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(migrations, MIGRATIONS.len() as i64);
    }

    #[test]
    fn migrate_is_idempotent() {
        let conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        // 重复执行不报错、不重复建表
        migrate(&conn).unwrap();
        assert_eq!(
            current_version(&conn).unwrap(),
            MIGRATIONS.last().unwrap().version
        );
    }

    #[test]
    fn open_creates_and_applies() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open(dir.path().join("t.db")).unwrap();
        assert_eq!(
            current_version(&conn).unwrap(),
            MIGRATIONS.last().unwrap().version
        );
        // WAL 模式生效
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode.to_lowercase(), "wal");
    }

    #[test]
    fn foreign_keys_and_cascade() {
        let conn = open_in_memory_fresh();
        conn.execute(
            "INSERT INTO devices (device_id, display_name) VALUES ('d1', '设备一')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO transfers (task_id, direction, file_count, total_bytes, status)
             VALUES ('t1', 'send', 1, 10, 'done')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO transfer_files (task_id, file_index, name, size, sha256)
             VALUES ('t1', 0, 'a.txt', 10, '00')",
            [],
        )
        .unwrap();
        // 删除任务级联删除文件
        conn.execute("DELETE FROM transfers WHERE task_id='t1'", [])
            .unwrap();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM transfer_files", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
    }

    fn open_in_memory_fresh() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        migrate(&conn).unwrap();
        conn
    }

    #[test]
    fn device_upsert_trust_revoke_flow() {
        let conn = open_in_memory_fresh();

        devices::upsert(&conn, "dev-a", "设备甲", "windows").unwrap();
        devices::upsert(&conn, "dev-b", "设备乙", "macos").unwrap();
        // upsert 不覆盖信任状态（再次发现不自动信任）
        devices::upsert(&conn, "dev-a", "设备甲2", "windows").unwrap();
        let list = devices::list(&conn).unwrap();
        assert_eq!(list.len(), 2);
        assert!(!list.iter().any(|d| d.device_id == "dev-a" && d.trusted));
        assert_eq!(list[0].display_name, "设备甲2");

        devices::set_trusted(&conn, "dev-a", true).unwrap();
        assert_eq!(devices::trusted_ids(&conn).unwrap(), vec!["dev-a"]);

        devices::set_trusted(&conn, "dev-a", false).unwrap();
        assert!(devices::trusted_ids(&conn).unwrap().is_empty());

        assert!(devices::remove(&conn, "dev-a").unwrap());
        assert!(!devices::remove(&conn, "dev-a").unwrap());
        assert_eq!(devices::list(&conn).unwrap().len(), 1);
    }

    #[test]
    fn groups_lifecycle_and_export() {
        let conn = open_in_memory_fresh();
        devices::upsert(&conn, "dev-1", "甲", "windows").unwrap();
        devices::upsert(&conn, "dev-2", "乙", "linux").unwrap();
        let gid = groups::create(&conn, "办公室").unwrap();
        groups::add_device(&conn, &gid, "dev-1").unwrap();
        groups::add_device(&conn, &gid, "dev-1").unwrap(); // 幂等
        groups::add_device(&conn, &gid, "dev-2").unwrap();
        let list = groups::list(&conn).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].device_ids, vec!["dev-1", "dev-2"]);
        assert!(groups::remove_device(&conn, &gid, "dev-1").unwrap());
        assert_eq!(groups::list(&conn).unwrap()[0].device_ids, vec!["dev-2"]);
        // 删除设备时成员级联清理
        devices::remove(&conn, "dev-2").unwrap();
        assert!(groups::list(&conn).unwrap()[0].device_ids.is_empty());
        assert!(groups::rename(&conn, &gid, "家里").unwrap());
        assert_eq!(groups::list(&conn).unwrap()[0].name, "家里");
        assert!(groups::delete(&conn, &gid).unwrap());

        // 导出（空与有数据）
        assert_eq!(transfers::export_json(&conn).unwrap(), "[]");
        transfers::record_task(
            &conn,
            "t-exp",
            "send",
            "dev-1",
            "甲",
            &[transfers::FileRecord {
                name: "a".into(),
                size: 1,
                sha256: "00".repeat(32),
                source_path: None,
            }],
        )
        .unwrap();
        let json = transfers::export_json(&conn).unwrap();
        assert!(json.contains("t-exp"));
        assert!(json.starts_with('['));
    }

    #[test]
    fn device_alias_and_favorite() {
        let conn = open_in_memory_fresh();
        devices::upsert(&conn, "dev-x", "原始名", "windows").unwrap();
        assert!(devices::set_alias(&conn, "dev-x", Some("我的笔记本")).unwrap());
        assert!(devices::set_favorite(&conn, "dev-x", true).unwrap());
        let list = devices::list(&conn).unwrap();
        assert_eq!(list[0].alias.as_deref(), Some("我的笔记本"));
        assert!(list[0].favorite);
        // 清空别名
        assert!(devices::set_alias(&conn, "dev-x", None).unwrap());
        assert!(devices::list(&conn).unwrap()[0].alias.is_none());
    }

    #[test]
    fn transfer_history_lifecycle() {
        let conn = open_in_memory_fresh();
        let files = vec![
            transfers::FileRecord {
                name: "a.txt".into(),
                size: 10,
                sha256: "aa".repeat(32),
                source_path: Some("C:/src/a.txt".into()),
            },
            transfers::FileRecord {
                name: "d/b.bin".into(),
                size: 20,
                sha256: "bb".repeat(32),
                source_path: None,
            },
        ];
        transfers::record_task(&conn, "t1", "send", "dev-a", "设备甲", &files).unwrap();

        let recent = transfers::list_recent(&conn, 10).unwrap();
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0]["status"], "active");
        assert_eq!(recent[0]["total_bytes"], 30);

        // 成功结束
        transfers::finish_task(&conn, "t1", true, None, "lan_direct").unwrap();
        // 跨会话重试路径可读回（仅 source_path 非空的条目）
        assert_eq!(
            transfers::retry_paths(&conn, "t1").unwrap(),
            vec!["C:/src/a.txt".to_string()]
        );
        let recent = transfers::list_recent(&conn, 10).unwrap();
        assert_eq!(recent[0]["status"], "done");
        assert_eq!(recent[0]["verified"], 1);
        assert_eq!(recent[0]["connection_type"], "lan_direct");

        // 失败任务（错误信息含种类）
        transfers::record_task(&conn, "t2", "recv", "dev-b", "设备乙", &files).unwrap();
        let err = crate::error::TransoraError::IntegrityMismatch {
            expected: "x".into(),
            actual: "y".into(),
        };
        transfers::finish_task(&conn, "t2", false, Some(&err), "p2p").unwrap();
        let recent = transfers::list_recent(&conn, 10).unwrap();
        let t2 = recent.iter().find(|t| t["task_id"] == "t2").unwrap();
        assert_eq!(t2["status"], "failed");
        assert_eq!(t2["error_kind"], "integrity");
    }
}
