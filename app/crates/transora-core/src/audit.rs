//! 企业审计上报（V2.0）：最小元数据事件队列与批量上报。
//!
//! 设计（docs/design/control-plane.md §4/§5）：
//! - 仅上报白名单字段：发起/接收设备、方向、字节数、文件数、结果、连接类型、时间；
//!   **文件名、路径、文件内容永不采集**；
//! - 仅在纳管状态下上报（由调用方按 `PolicyManager::is_managed` 判断）；
//! - 上报失败不影响传输，事件保留在队列（有上限，丢最旧）。

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::error::{Result, TransoraError};

/// 队列上限（超出丢最旧；避免长时间离线积压内存）。
const MAX_QUEUED_EVENTS: usize = 1000;
/// 单次上报批量上限（与控制面 `maxAuditBatch` 一致）。
const MAX_BATCH: usize = 200;

/// 一条审计事件（白名单字段，与 `control-plane` 的 `AuditEvent` 输入对齐）。
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AuditEvent {
    pub actor_device: String,
    pub peer_device: String,
    /// send | recv
    pub direction: String,
    pub bytes: u64,
    pub file_count: u32,
    /// ok | rejected | failed | cancelled
    pub result: String,
    /// direct | relay | lan
    pub connection: String,
    /// RFC3339（客户端时钟）
    pub occurred_at: String,
}

impl AuditEvent {
    /// 构造并做基本字段净化（截断过长设备 ID；枚举不在本地校验，服务端兜底）。
    pub fn new(
        actor_device: &str,
        peer_device: &str,
        direction: &str,
        bytes: u64,
        file_count: u32,
        result: &str,
        connection: &str,
    ) -> Self {
        Self {
            actor_device: truncate(actor_device, 128),
            peer_device: truncate(peer_device, 128),
            direction: direction.to_string(),
            bytes,
            file_count,
            result: result.to_string(),
            connection: normalize_connection(connection).to_string(),
            occurred_at: now_rfc3339(),
        }
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.len() <= n {
        s.to_string()
    } else {
        s.chars().take(n).collect()
    }
}

/// 连接类型归一到 direct | relay | lan（未知按 direct 记，避免丢失事件）。
fn normalize_connection(c: &str) -> &'static str {
    let lower = c.to_ascii_lowercase();
    if lower.contains("relay") {
        "relay"
    } else if lower.contains("lan") || lower.contains("local") {
        "lan"
    } else {
        "direct"
    }
}

/// RFC3339 UTC 时间（不引入 chrono：手动格式化 epoch 秒）。
fn now_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    epoch_to_rfc3339(secs)
}

/// epoch 秒 → `YYYY-MM-DDTHH:MM:SSZ`（仅 UTC；审计时间精度到秒足够）。
fn epoch_to_rfc3339(secs: u64) -> String {
    let days = secs / 86400;
    let rem = secs % 86400;
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    // civil_from_days（Howard Hinnant 算法）
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

/// 审计事件队列：线程安全；`flush` 批量上报，成功后才出队。
pub struct AuditQueue {
    events: Mutex<Vec<AuditEvent>>,
}

impl Default for AuditQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl AuditQueue {
    pub fn new() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
        }
    }

    /// 入队（队列满丢最旧）。返回当前积压条数。
    pub fn record(&self, event: AuditEvent) -> usize {
        let mut q = self.events.lock().unwrap();
        q.push(event);
        if q.len() > MAX_QUEUED_EVENTS {
            let drop_n = q.len() - MAX_QUEUED_EVENTS;
            q.drain(..drop_n);
        }
        q.len()
    }

    /// 当前积压条数。
    pub fn pending(&self) -> usize {
        self.events.lock().unwrap().len()
    }

    /// 批量上报（最多 `MAX_BATCH` 条/次）：`POST {base}/v1/audit`，Bearer 设备 token。
    /// 成功 → 移除已上报事件并返回条数；失败 → 队列不变。
    pub async fn flush(&self, base_url: &str, device_token: &str) -> Result<usize> {
        let batch: Vec<AuditEvent> = {
            let q = self.events.lock().unwrap();
            q.iter().take(MAX_BATCH).cloned().collect()
        };
        if batch.is_empty() {
            return Ok(0);
        }
        let url = format!("{}/v1/audit", base_url.trim_end_matches('/'));
        let resp = reqwest::Client::new()
            .post(&url)
            .header("Authorization", format!("Bearer {device_token}"))
            .timeout(std::time::Duration::from_secs(15))
            .json(&serde_json::json!({ "events": batch }))
            .send()
            .await
            .map_err(|e| TransoraError::Config(format!("审计上报失败: {e}")))?;
        if !resp.status().is_success() {
            return Err(TransoraError::Config(format!(
                "审计上报失败: HTTP {}",
                resp.status()
            )));
        }
        // 成功后出队（只移除已上报的这批）
        let mut q = self.events.lock().unwrap();
        q.drain(..batch.len());
        Ok(batch.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_sanitizes_fields() {
        let e = AuditEvent::new(&"a".repeat(300), "dev-b", "send", 1024, 2, "ok", "Relay");
        assert_eq!(e.actor_device.chars().count(), 128, "超长设备 ID 截断");
        assert_eq!(e.connection, "relay", "连接类型归一");
        assert!(e.occurred_at.ends_with('Z') && e.occurred_at.len() == 20);
        // 归一的其它情况
        assert_eq!(normalize_connection("LAN"), "lan");
        assert_eq!(normalize_connection("weird"), "direct");
    }

    #[test]
    fn epoch_format_matches_known_dates() {
        assert_eq!(epoch_to_rfc3339(0), "1970-01-01T00:00:00Z");
        // 2026-12-14T00:00:00Z（= 1797206400）
        assert_eq!(epoch_to_rfc3339(1_797_206_400), "2026-12-14T00:00:00Z");
    }

    #[test]
    fn queue_bounded_drops_oldest() {
        let q = AuditQueue::new();
        for i in 0..(MAX_QUEUED_EVENTS + 5) {
            q.record(AuditEvent::new(
                "a", "b", "send", i as u64, 1, "ok", "direct",
            ));
        }
        assert_eq!(q.pending(), MAX_QUEUED_EVENTS);
        // 最旧 5 条被丢弃：队首 bytes == 5
        {
            let events = q.events.lock().unwrap();
            assert_eq!(events[0].bytes, 5);
        }
    }

    #[test]
    fn flush_posts_batch_and_keeps_on_failure() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let q = AuditQueue::new();
            q.record(AuditEvent::new(
                "dev-a", "browser", "send", 10, 1, "ok", "relay",
            ));
            q.record(AuditEvent::new(
                "dev-a", "dev-b", "recv", 20, 2, "ok", "direct",
            ));

            // 服务器不可达 → 失败且队列不变
            assert!(q.flush("http://127.0.0.1:1", "tok").await.is_err());
            assert_eq!(q.pending(), 2);

            // 假控制面 202 → 成功出队
            let port = spawn_fake_server(202, r#"{"saved":2}"#);
            let ok = q
                .flush(&format!("http://127.0.0.1:{port}"), "tok")
                .await
                .unwrap();
            assert_eq!(ok, 2);
            assert_eq!(q.pending(), 0);
            // 空队列 flush 直接返回 0
            assert_eq!(q.flush("http://127.0.0.1:1", "tok").await.unwrap(), 0);
        });
    }

    fn spawn_fake_server(status: u16, body: &'static str) -> u16 {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut sock, _)) = listener.accept() {
                let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                let mut buf = [0u8; 65536];
                let _ = sock.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 {status} T\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes());
            }
        });
        port
    }
}
