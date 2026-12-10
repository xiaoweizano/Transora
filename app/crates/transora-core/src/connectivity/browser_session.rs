//! 浏览器临时会话（V1.1）。
//!
//! 设计（02_REQUIREMENTS V1.1 / 04 协议）：
//! - **一次性邀请**：桌面端生成邀请 token（32 字节随机），60 分钟内有效、只能使用一次；
//! - **临时会话**：浏览器经邀请建立会话后，会话有效期 60 分钟（可撤销）；
//! - **撤销**：桌面端可随时撤销会话，撤销后连接被关闭；
//! - 浏览器仅经 Relay（WebSocket）连接（浏览器无 UDP 直连能力）；
//! - 传输复用现有 ProtocolMessage 流（同一会话连接上的 bi 流）。
//!
//! 时间一律用 Unix 毫秒注入（便于测试与可控过期）。

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::error::{Result, TransoraError};

/// 浏览器会话 ALPN（握手 + 后续传输复用同一连接的不同 bi 流）。
pub const BROWSER_SESSION_ALPN: &[u8] = b"transora/browser-session/1";
/// 邀请有效期：60 分钟。
pub const INVITE_TTL_MS: u64 = 60 * 60 * 1000;
/// 会话有效期（从激活起）：60 分钟。
pub const SESSION_TTL_MS: u64 = 60 * 60 * 1000;

/// 浏览器 → 桌面端握手消息。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BrowserHello {
    /// 邀请 token（hex）
    pub token: String,
    /// 浏览器标识（UA 摘要，用于会话列表展示）
    pub browser: String,
}

/// 桌面端 → 浏览器握手应答。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionAck {
    pub ok: bool,
    pub reason: Option<String>,
    /// 桌面端展示名（浏览器 UI 显示"正在与 <名称> 连接"）
    pub desktop_name: String,
    /// 会话 ID（ok=true 时），浏览器可随后的请求中回落展示
    pub session_id: Option<String>,
}

/// 邀请（展示给用户）。
#[derive(Debug, Clone, Serialize)]
pub struct Invite {
    /// 一次性 token（hex 64）
    pub token: String,
    /// 过期时间（Unix 毫秒）
    pub expires_at: u64,
    /// 邀请链接（浏览器打开后由 Web 客户端解析）
    pub link: String,
}

#[derive(Debug, Clone)]
struct InviteEntry {
    created_at: u64,
    used: bool,
}

#[derive(Debug, Clone)]
struct SessionEntry {
    browser: String,
    created_at: u64,
    revoked: bool,
}

/// 活跃会话视图（供 UI 列表）。
#[derive(Debug, Clone, Serialize)]
pub struct SessionInfo {
    pub session_id: String,
    pub browser: String,
    pub created_at: u64,
    pub expires_at: u64,
}

/// 浏览器会话管理（桌面端）。
#[derive(Default)]
pub struct SessionManager {
    invites: HashMap<String, InviteEntry>,
    sessions: HashMap<String, SessionEntry>,
}

impl SessionManager {
    /// 生成一次性邀请（token 32 字节随机 + 链接）。
    ///
    /// `link_base`：邀请链接前缀（如 `transora://join` 或 Web 客户端地址），
    /// 链接自动附加 `?t=<token>`。
    pub fn create_invite(&mut self, now_ms: u64, link_base: &str) -> Invite {
        use rand::Rng;
        let mut raw = [0u8; 32];
        rand::rng().fill(&mut raw);
        let token = hex::encode(raw);
        self.invites.insert(
            token.clone(),
            InviteEntry {
                created_at: now_ms,
                used: false,
            },
        );
        Invite {
            link: format!("{link_base}?t={token}"),
            token,
            expires_at: now_ms + INVITE_TTL_MS,
        }
    }

    /// 浏览器出示 token：校验（存在/未过期/未使用）→ 激活会话（一次性消费）。
    pub fn accept(&mut self, token: &str, browser: &str, now_ms: u64) -> Result<(String, u64)> {
        let Some(invite) = self.invites.get_mut(token) else {
            return Err(TransoraError::Rejected {
                reason: "邀请无效（不存在或已失效）".into(),
            });
        };
        if invite.used {
            return Err(TransoraError::Rejected {
                reason: "邀请已被使用（一次性）".into(),
            });
        }
        if now_ms > invite.created_at + INVITE_TTL_MS {
            return Err(TransoraError::Rejected {
                reason: "邀请已过期".into(),
            });
        }
        invite.used = true;
        // 会话 ID：随机短 ID
        use rand::Rng;
        let session_id = hex::encode(rand::rng().random::<[u8; 8]>());
        self.sessions.insert(
            session_id.clone(),
            SessionEntry {
                browser: browser.to_string(),
                created_at: now_ms,
                revoked: false,
            },
        );
        Ok((session_id, now_ms + SESSION_TTL_MS))
    }

    /// 会话是否仍有效（存在、未撤销、未过期）。
    pub fn is_valid(&self, session_id: &str, now_ms: u64) -> bool {
        self.sessions
            .get(session_id)
            .map(|s| !s.revoked && now_ms < s.created_at + SESSION_TTL_MS)
            .unwrap_or(false)
    }

    /// 撤销会话（返回是否存在）。
    pub fn revoke(&mut self, session_id: &str) -> bool {
        match self.sessions.get_mut(session_id) {
            Some(s) => {
                s.revoked = true;
                true
            }
            None => false,
        }
    }

    /// 移除已结束的会话（连接断开时调用）。
    pub fn remove(&mut self, session_id: &str) {
        self.sessions.remove(session_id);
    }

    /// 活跃会话列表（清理过期邀请后返回）。
    pub fn active_sessions(&mut self, now_ms: u64) -> Vec<SessionInfo> {
        self.invites
            .retain(|_, i| !i.used && now_ms <= i.created_at + INVITE_TTL_MS);
        self.sessions
            .iter()
            .filter(|(_, s)| !s.revoked && now_ms < s.created_at + SESSION_TTL_MS)
            .map(|(id, s)| SessionInfo {
                session_id: id.clone(),
                browser: s.browser.clone(),
                created_at: s.created_at,
                expires_at: s.created_at + SESSION_TTL_MS,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invite_is_one_time() {
        let mut m = SessionManager::default();
        let inv = m.create_invite(1000, "transora://join");
        assert!(inv.link.contains(&inv.token));
        let (sid, exp) = m.accept(&inv.token, "chrome", 2000).unwrap();
        assert_eq!(exp, 2000 + SESSION_TTL_MS);
        assert!(m.is_valid(&sid, 3000));
        // 第二次使用同一邀请必须失败（一次性）
        let err = m.accept(&inv.token, "firefox", 3000).unwrap_err();
        assert!(err.to_string().contains("已被使用"));
    }

    #[test]
    fn invite_expires() {
        let mut m = SessionManager::default();
        let inv = m.create_invite(0, "x");
        let err = m
            .accept(&inv.token, "chrome", INVITE_TTL_MS + 1)
            .unwrap_err();
        assert!(err.to_string().contains("已过期"));
    }

    #[test]
    fn session_revoke_and_expiry() {
        let mut m = SessionManager::default();
        let inv = m.create_invite(0, "x");
        let (sid, _) = m.accept(&inv.token, "chrome", 0).unwrap();
        assert!(m.is_valid(&sid, 1000));
        assert!(m.revoke(&sid));
        assert!(!m.is_valid(&sid, 1001));
        // 过期
        let inv2 = m.create_invite(0, "x");
        let (sid2, _) = m.accept(&inv2.token, "chrome", 0).unwrap();
        assert!(!m.is_valid(&sid2, SESSION_TTL_MS + 1));
    }

    #[test]
    fn unknown_token_rejected() {
        let mut m = SessionManager::default();
        assert!(m.accept("deadbeef", "chrome", 0).is_err());
    }

    #[test]
    fn active_sessions_cleans_and_lists() {
        let mut m = SessionManager::default();
        let inv = m.create_invite(0, "x");
        let (sid, _) = m.accept(&inv.token, "chrome", 0).unwrap();
        let list = m.active_sessions(1000);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].session_id, sid);
        // 过期后列表清空
        assert!(m.active_sessions(SESSION_TTL_MS + 1).is_empty());
    }

    #[test]
    fn token_entropy_format() {
        let mut m = SessionManager::default();
        let i1 = m.create_invite(0, "x");
        let i2 = m.create_invite(0, "x");
        assert_eq!(i1.token.len(), 64); // 32 字节 hex
        assert_ne!(i1.token, i2.token);
    }
}

/// 会话事件（桌面端 UI/日志）。
#[derive(Debug, Clone, serde::Serialize)]
pub enum SessionEvent {
    Joined {
        session_id: String,
        browser: String,
    },
    TransferDone {
        task_id: String,
        ok: bool,
        files: Vec<crate::protocol::ManifestFile>,
    },
    Left {
        session_id: String,
        reason: String,
    },
}

/// 服务一个浏览器会话连接（桌面端 accept 侧）。
///
/// 协议：
/// 1. 第一个 bi 流：浏览器发 `BrowserHello` → 桌面端验 token → 回 `SessionAck`；
/// 2. 之后每个 bi 流 = 一次传输任务（浏览器为发送方，协议与桌面端一致）；
/// 3. 会话被撤销/过期时，桌面端关闭连接。
///
/// 会话期间每次传输都经 `decide` 确认（浏览器会话同样不静默接收）。
pub async fn serve_browser_session(
    conn: &iroh::endpoint::Connection,
    sessions: &std::sync::Mutex<SessionManager>,
    desktop_name: &str,
    base_dir: &std::path::Path,
    decide: &(dyn Fn(super::transfer::IncomingContext) -> super::transfer::futures_util_boxed::PolicyFuture
          + Send
          + Sync),
    mut on_event: impl FnMut(SessionEvent) + Send,
) -> Result<()> {
    let now_ms = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    };

    // ── 握手：第一个 bi 流 ──
    let (mut send, mut recv) = conn
        .accept_bi()
        .await
        .map_err(|e| TransoraError::Connection(format!("浏览器会话握手失败: {e}")))?;
    let hello_bytes = super::transfer::read_frame(&mut recv).await?;
    let hello: BrowserHello = serde_json::from_slice(&hello_bytes)
        .map_err(|e| TransoraError::Protocol(format!("握手解析失败: {e}")))?;
    // 先在锁作用域内完成校验，避免 MutexGuard 跨 await（future 必须 Send）
    let accept_result = {
        let mut m = sessions.lock().unwrap();
        m.accept(&hello.token, &hello.browser, now_ms())
    };
    let session_id = match accept_result {
        Ok((id, _)) => id,
        Err(e) => {
            let ack = SessionAck {
                ok: false,
                reason: Some(e.user_message()),
                desktop_name: desktop_name.to_string(),
                session_id: None,
            };
            let _ = super::transfer::write_frame(
                &mut send,
                &serde_json::to_vec(&ack).unwrap_or_default(),
            )
            .await;
            // 等待应答送达后再关闭连接（避免拒绝信息丢失）
            let _ = send.finish();
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            return Err(e);
        }
    };
    let ack = SessionAck {
        ok: true,
        reason: None,
        desktop_name: desktop_name.to_string(),
        session_id: Some(session_id.clone()),
    };
    super::transfer::write_frame(&mut send, &serde_json::to_vec(&ack).unwrap_or_default()).await?;
    let _ = send.finish();
    on_event(SessionEvent::Joined {
        session_id: session_id.clone(),
        browser: hello.browser.clone(),
    });

    // ── 传输循环：每个 bi 流 = 一次任务 ──
    let result = loop {
        // 会话有效性检查（撤销/过期 → 立即结束）
        let still_valid = {
            let m = sessions.lock().unwrap();
            m.is_valid(&session_id, now_ms())
        };
        if !still_valid {
            break Err(TransoraError::Rejected {
                reason: "会话已撤销或过期".into(),
            });
        }
        let (mut task_send, mut task_recv) = match conn.accept_bi().await {
            Ok(s) => s,
            Err(_) => break Ok(()), // 对端关闭连接
        };
        let connection = super::transfer::connection_kind(conn);
        let decide_one = move |ctx: super::transfer::IncomingContext| decide(ctx);
        match super::transfer::run_recv_stream(
            &mut task_send,
            &mut task_recv,
            base_dir,
            decide_one,
            &connection,
        )
        .await
        {
            Ok((outcome, _)) => {
                on_event(SessionEvent::TransferDone {
                    task_id: outcome.task_id,
                    ok: outcome.verified,
                    files: outcome.files,
                });
            }
            Err(e) => {
                on_event(SessionEvent::TransferDone {
                    task_id: String::new(),
                    ok: false,
                    files: Vec::new(),
                });
                tracing::info!(error_kind = %e.kind(), "浏览器会话传输失败");
            }
        }
        // 继续下一轮（连接关闭时 accept_bi 返回 None → Ok 退出）
    };

    sessions.lock().unwrap().remove(&session_id);
    on_event(SessionEvent::Left {
        session_id,
        reason: match &result {
            Ok(()) => "连接关闭".into(),
            Err(e) => e.user_message(),
        },
    });
    result
}
