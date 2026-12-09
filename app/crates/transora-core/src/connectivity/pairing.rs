//! 设备配对：6 位配对码 + 限时验证，通过专用 ALPN 完成。
//!
//! 安全约束（04 协议）：
//! - 配对码短时有效、限速、防猜测（3 次失败冷却 60 秒）；
//! - 连接本身已经过 iroh TLS（连接即公钥认证），配对码只是
//!   "物理在场证明"——能说出码字的设备确实看到了屏幕；
//! - 配对成功 = 双方互存对方设备 ID 到可信设备表；
//! - 撤销：从可信设备表移除即可（新会话被拒绝，撤销即时生效）。

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::{Result, TransoraError};
use crate::identity::DeviceIdentity;

/// 配对协议 ALPN。
pub const PAIRING_ALPN: &[u8] = b"transora/pairing/1";
/// 配对码有效期。
pub const CODE_TTL: Duration = Duration::from_secs(120);
/// 验证失败冷却（同一来源连续失败达阈值后）。
pub const FAIL_COOLDOWN: Duration = Duration::from_secs(60);
/// 冷却阈值。
pub const MAX_ATTEMPTS: u32 = 3;

/// 6 位配对码（10^6 空间，配合限速防猜测）。
#[derive(Debug, Clone, PartialEq)]
pub struct PairingCode(pub u32);

impl PairingCode {
    /// 生成新配对码（100000–999999）。
    pub fn generate() -> Self {
        use rand::Rng;
        PairingCode(rand::rng().random_range(100_000..1_000_000))
    }

    pub fn as_str(&self) -> String {
        format!("{:06}", self.0)
    }
}

/// 展示中的配对码 + 过期时间（发起方状态）。
#[derive(Debug)]
pub struct ActivePairing {
    pub code: PairingCode,
    pub expires_at: Instant,
    pub attempts: u32,
    pub cooldown_until: Option<Instant>,
}

impl ActivePairing {
    pub fn new() -> Self {
        Self {
            code: PairingCode::generate(),
            expires_at: Instant::now() + CODE_TTL,
            attempts: 0,
            cooldown_until: None,
        }
    }

    /// 是否仍在有效期且未被冷却锁死。
    pub fn is_active(&self) -> bool {
        Instant::now() < self.expires_at
            && self
                .cooldown_until
                .map(|t| Instant::now() >= t)
                .unwrap_or(true)
    }

    /// 验证一次提交的码。失败递增计数，达到阈值进入冷却。
    pub fn check(&mut self, submitted: &str) -> Result<()> {
        if !self.is_active() {
            return Err(TransoraError::Rejected {
                reason: "配对码已过期或被冷却，请重新发起".into(),
            });
        }
        if submitted != self.code.as_str() {
            self.attempts += 1;
            if self.attempts >= MAX_ATTEMPTS {
                self.cooldown_until = Some(Instant::now() + FAIL_COOLDOWN);
                self.attempts = 0;
                return Err(TransoraError::Rejected {
                    reason: "配对码错误次数过多，已锁定 60 秒".into(),
                });
            }
            return Err(TransoraError::Rejected {
                reason: format!("配对码错误（还剩 {} 次机会）", MAX_ATTEMPTS - self.attempts),
            });
        }
        Ok(())
    }
}

impl Default for ActivePairing {
    fn default() -> Self {
        Self::new()
    }
}

/// 配对请求载荷（请求方 → 发起方）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PairRequest {
    /// 展示的配对码
    pub code: String,
    /// 请求方展示名
    pub display_name: String,
    /// 请求方平台
    pub platform: String,
}

/// 配对响应（发起方 → 请求方）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PairResponse {
    pub accepted: bool,
    /// 拒绝原因（accepted=false 时），供 UI 展示
    pub reason: Option<String>,
    /// 发起方展示名
    pub display_name: String,
    /// 发起方平台
    pub platform: String,
}

/// 平台标识（编译期确定，写入发现/配对消息）。
pub fn current_platform() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "windows"
    }
    #[cfg(target_os = "macos")]
    {
        "macos"
    }
    #[cfg(target_os = "linux")]
    {
        "linux"
    }
    #[cfg(target_os = "android")]
    {
        "android"
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        target_os = "linux",
        target_os = "android"
    )))]
    {
        "unknown"
    }
}

/// 配对会话管理（发起方侧）。同时只允许一个活跃配对。
#[derive(Default)]
pub struct PairingSession {
    active: Option<ActivePairing>,
}

impl PairingSession {
    /// 开始新的配对会话，返回展示给用户的码。
    pub fn start(&mut self) -> PairingCode {
        self.active = Some(ActivePairing::new());
        self.active.as_ref().unwrap().code.clone()
    }

    /// 处理远端提交的配对请求。返回 PairResponse（永远不 panic，所有失败都是结构化拒绝）。
    pub fn handle_request(&mut self, req: &PairRequest, me: &DeviceIdentity) -> PairResponse {
        let deny = |reason: String| PairResponse {
            accepted: false,
            reason: Some(reason),
            display_name: me.display_name().to_string(),
            platform: current_platform().to_string(),
        };
        let Some(session) = self.active.as_mut() else {
            return deny("当前没有进行中的配对".into());
        };
        match session.check(&req.code) {
            Ok(()) => PairResponse {
                accepted: true,
                reason: None,
                display_name: me.display_name().to_string(),
                platform: current_platform().to_string(),
            },
            Err(e) => deny(e.to_string()),
        }
    }

    /// 配对完成后清理会话（一次性）。
    pub fn finish(&mut self) {
        self.active = None;
    }
}

/// 独立限制器：拒绝未发起配对时的猜测请求（按来源 IP 计数）。
/// 用于"没有活跃配对也持续被连接"的场景，防止端口扫描式猜测。
#[derive(Default)]
pub struct AttemptGuard {
    failures: HashMap<Ipv4Addr, (u32, Option<Instant>)>,
}

impl AttemptGuard {
    pub fn record_failure(&mut self, ip: Ipv4Addr) {
        let e = self.failures.entry(ip).or_insert((0, None));
        e.0 += 1;
        if e.0 >= MAX_ATTEMPTS {
            e.1 = Some(Instant::now() + FAIL_COOLDOWN);
            e.0 = 0;
        }
    }

    /// 来源是否被冷却锁定。
    pub fn is_locked(&self, ip: Ipv4Addr) -> bool {
        self.failures
            .get(&ip)
            .and_then(|(_, t)| *t)
            .map(|t| Instant::now() < t)
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_format_and_range() {
        for _ in 0..50 {
            let c = PairingCode::generate();
            let s = c.as_str();
            assert_eq!(s.len(), 6);
            assert!(s.parse::<u32>().unwrap() >= 100_000);
        }
    }

    #[test]
    fn pairing_flow_accepts_correct_code() {
        let me = DeviceIdentity::generate("发起方");
        let mut session = PairingSession::default();
        let code = session.start();
        let resp = session.handle_request(
            &PairRequest {
                code: code.as_str(),
                display_name: "请求方".into(),
                platform: "windows".into(),
            },
            &me,
        );
        assert!(resp.accepted);
        session.finish();
    }

    #[test]
    fn pairing_rejects_wrong_code_then_locks() {
        let me = DeviceIdentity::generate("发起方");
        let mut session = PairingSession::default();
        session.start();
        let submit = |s: &mut PairingSession| {
            s.handle_request(
                &PairRequest {
                    code: "000000".into(),
                    display_name: "x".into(),
                    platform: "windows".into(),
                },
                &me,
            )
        };
        assert!(!submit(&mut session).accepted);
        assert!(!submit(&mut session).accepted);
        let third = submit(&mut session);
        assert!(!third.accepted);
        assert!(third.reason.unwrap().contains("锁定"), "第三次应触发冷却");
        // 冷却期内正确码也被拒绝
        let code = session.active.as_ref().unwrap().code.clone();
        let resp = session.handle_request(
            &PairRequest {
                code: code.as_str(),
                display_name: "x".into(),
                platform: "windows".into(),
            },
            &me,
        );
        assert!(!resp.accepted);
    }

    #[test]
    fn no_active_session_denies() {
        let me = DeviceIdentity::generate("无会话");
        let mut session = PairingSession::default();
        let resp = session.handle_request(
            &PairRequest {
                code: "123456".into(),
                display_name: "x".into(),
                platform: "windows".into(),
            },
            &me,
        );
        assert!(!resp.accepted);
    }

    #[test]
    fn attempt_guard_locks_after_threshold() {
        let mut guard = AttemptGuard::default();
        let ip = Ipv4Addr::new(192, 168, 1, 99);
        assert!(!guard.is_locked(ip));
        guard.record_failure(ip);
        guard.record_failure(ip);
        assert!(!guard.is_locked(ip));
        guard.record_failure(ip);
        assert!(guard.is_locked(ip), "三次失败后应锁定");
        // 其他 IP 不受影响
        assert!(!guard.is_locked(Ipv4Addr::new(192, 168, 1, 100)));
    }

    #[test]
    fn platform_identifier_is_set() {
        assert!(!current_platform().is_empty());
    }
}
