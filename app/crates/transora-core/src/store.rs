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
    conn.query_row("SELECT COALESCE(MAX(version), 0) FROM schema_migrations", [], |r| {
        r.get(0)
    })
    .map_err(crate::error::TransoraError::Db)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_db_migrates_to_latest() {
        let conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        assert_eq!(current_version(&conn).unwrap(), 2);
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
        assert_eq!(migrations, 2);
    }

    #[test]
    fn migrate_is_idempotent() {
        let conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        // 重复执行不报错、不重复建表
        migrate(&conn).unwrap();
        assert_eq!(current_version(&conn).unwrap(), 2);
    }

    #[test]
    fn open_creates_and_applies() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open(dir.path().join("t.db")).unwrap();
        assert_eq!(current_version(&conn).unwrap(), 2);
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
        conn.execute("DELETE FROM transfers WHERE task_id='t1'", []).unwrap();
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
}
