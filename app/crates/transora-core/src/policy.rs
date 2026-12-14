//! 企业策略（V2.0 前置）：本地强制执行企业下发的策略。
//!
//! 设计（docs/design/control-plane.md §4）：
//! - 控制面下发 `OrgPolicy`（JSON），客户端**本地强制执行**（离线可用）；
//! - 企业策略优先于用户设置；**不提供旁路开关**（CLAUDE.md 不可违反约束）；
//! - 校验为纯函数；`PolicyManager` 负责缓存与拉取（`refresh` 失败保留旧策略）。

use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{Result, TransoraError};

/// 策略缓存文件（数据目录内；只含策略字段，不含任何凭证）。
const POLICY_CACHE_FILE: &str = "policy.json";

const POLICY_REFRESH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// 企业策略（与 `control-plane` PoC 的下发 JSON 对齐）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OrgPolicy {
    pub version: u32,
    #[serde(default = "default_true")]
    pub relay_allowed: bool,
    #[serde(default)]
    pub relay_urls: Vec<String>,
    #[serde(default)]
    pub external_devices: bool,
    #[serde(default = "default_max_file")]
    pub max_file_bytes: u64,
    #[serde(default = "default_max_files")]
    pub max_files_per_task: usize,
    #[serde(default = "default_platforms")]
    pub allowed_platforms: Vec<String>,
}

fn default_true() -> bool {
    true
}
fn default_max_file() -> u64 {
    4 << 30
}
fn default_max_files() -> usize {
    1024
}
fn default_platforms() -> Vec<String> {
    vec![
        "windows".into(),
        "macos".into(),
        "linux".into(),
        "android".into(),
    ]
}

impl Default for OrgPolicy {
    fn default() -> Self {
        Self {
            version: 1,
            relay_allowed: true,
            relay_urls: Vec::new(),
            external_devices: false,
            max_file_bytes: default_max_file(),
            max_files_per_task: default_max_files(),
            allowed_platforms: default_platforms(),
        }
    }
}

impl OrgPolicy {
    /// 解析控制面下发的 JSON（未知字段忽略，保持向前兼容）。
    pub fn from_json(json: &str) -> Result<Self> {
        serde_json::from_str(json)
            .map_err(|e| TransoraError::Config(format!("企业策略解析失败: {e}")))
    }

    /// 校验一次传输任务是否被策略允许（文件数/单文件大小）。
    pub fn check_transfer(&self, file_count: usize, max_file_bytes: u64) -> Result<()> {
        if file_count > self.max_files_per_task {
            return Err(policy_err(format!(
                "企业策略限制：任务文件数 {} 超过上限 {}",
                file_count, self.max_files_per_task
            )));
        }
        if max_file_bytes > self.max_file_bytes {
            return Err(policy_err(format!(
                "企业策略限制：单文件大小 {} 超过上限 {}",
                max_file_bytes, self.max_file_bytes
            )));
        }
        Ok(())
    }

    /// Relay 使用校验：禁用则明确拒绝；配置了白名单则只允许列表内地址。
    pub fn check_relay(&self, relay_url: Option<&str>) -> Result<()> {
        let Some(url) = relay_url else {
            return Ok(());
        };
        if !self.relay_allowed {
            return Err(policy_err(
                "企业策略禁止 Relay（请管理员调整组织策略）".into(),
            ));
        }
        if !self.relay_urls.is_empty()
            && !self.relay_urls.iter().any(|allowed| {
                // 允许前缀匹配（如 https://relay.corp.example 配置项）
                url.starts_with(allowed.trim_end_matches('/'))
            })
        {
            return Err(policy_err(format!(
                "企业策略限制：Relay 地址 {url} 不在允许列表"
            )));
        }
        Ok(())
    }

    /// 外部设备（未配对）交互校验。
    pub fn check_external_device(&self, is_trusted: bool) -> Result<()> {
        if !is_trusted && !self.external_devices {
            return Err(policy_err(
                "企业策略禁止与外部设备传输（设备需由管理员批准）".into(),
            ));
        }
        Ok(())
    }

    /// 平台校验（对端平台，如发现广播中的 platform）。
    pub fn check_platform(&self, platform: &str) -> Result<()> {
        if !self
            .allowed_platforms
            .iter()
            .any(|p| p.eq_ignore_ascii_case(platform))
        {
            return Err(policy_err(format!("企业策略限制：不允许的平台 {platform}")));
        }
        Ok(())
    }
}

fn policy_err(reason: String) -> TransoraError {
    TransoraError::Rejected { reason }
}

/// 策略管理器：缓存当前生效策略 + 从控制面拉取刷新。
///
/// - 离线可用：`refresh` 失败时**保留**缓存策略（企业策略不因断网失效）；
/// - 无缓存/缓存损坏 → 默认策略（安全默认值：外部设备禁用）；
/// - **未纳管（从未收到企业策略）时不强制任何限制**，行为与个人版一致——
///   默认策略仅作为纳管前的占位（协议层自身上限仍生效）；
/// - 缓存文件含策略与来源作用域（`{"policy":…, "scope":"org"}`；兼容旧版纯策略格式），
///   不含设备 token 等凭证。
pub struct PolicyManager {
    cache_path: PathBuf,
    current: RwLock<OrgPolicy>,
    last_refresh: RwLock<Option<u64>>,
    managed: RwLock<bool>,
    /// 最近一次拉取的生效来源（org|group|device；None = 未知/旧缓存）。
    last_scope: RwLock<Option<String>>,
}

/// 缓存文件格式（v2：包装策略 + 作用域）。
#[derive(Serialize, Deserialize)]
struct PolicyCache {
    policy: OrgPolicy,
    #[serde(default)]
    scope: Option<String>,
}

impl PolicyManager {
    /// 从数据目录加载缓存；有有效缓存 → 已纳管；无/损坏 → 默认策略且未纳管。
    pub fn load_or_default(data_dir: &Path) -> Self {
        let cache_path = data_dir.join(POLICY_CACHE_FILE);
        let raw = std::fs::read(&cache_path).ok();
        // v2 包装格式优先；旧版纯策略格式向后兼容
        let (cached, scope) = raw
            .as_deref()
            .and_then(|b| serde_json::from_slice::<PolicyCache>(b).ok())
            .map(|c| (Some(c.policy), c.scope))
            .unwrap_or_else(|| {
                let legacy = raw
                    .as_deref()
                    .and_then(|b| OrgPolicy::from_json(&String::from_utf8_lossy(b)).ok());
                (legacy, None)
            });
        Self {
            managed: RwLock::new(cached.is_some()),
            current: RwLock::new(cached.unwrap_or_default()),
            cache_path,
            last_refresh: RwLock::new(None),
            last_scope: RwLock::new(scope),
        }
    }

    /// 是否已纳管（收到过企业策略）。
    pub fn is_managed(&self) -> bool {
        *self.managed.read().unwrap()
    }

    /// 当前生效策略（快照）。
    pub fn current(&self) -> OrgPolicy {
        self.current.read().unwrap().clone()
    }

    /// 最近一次成功拉取的 Unix 秒（None = 从未拉取，使用默认/缓存）。
    pub fn last_refresh(&self) -> Option<u64> {
        *self.last_refresh.read().unwrap()
    }

    /// 生效策略来源（org|group|device；None = 未知）。
    pub fn last_scope(&self) -> Option<String> {
        self.last_scope.read().unwrap().clone()
    }

    /// 应用策略并写缓存（refresh 成功路径与测试注入共用；正常 UI 无旁路入口）。
    pub fn apply(&self, policy: OrgPolicy) -> Result<()> {
        self.apply_with_scope(policy, None)
    }

    /// 应用策略（带来源作用域）并写缓存。
    pub fn apply_with_scope(&self, policy: OrgPolicy, scope: Option<String>) -> Result<()> {
        let cache = PolicyCache {
            policy: policy.clone(),
            scope: scope.clone(),
        };
        let json = serde_json::to_string(&cache)
            .map_err(|e| TransoraError::Config(format!("策略序列化失败: {e}")))?;
        std::fs::write(&self.cache_path, json)?;
        *self.current.write().unwrap() = policy;
        *self.managed.write().unwrap() = true;
        *self.last_scope.write().unwrap() = scope;
        Ok(())
    }

    /// 从控制面拉取生效策略（`GET {base}/v1/policies/effective`，Bearer 设备 token）。
    /// 成功 → 更新缓存；失败 → 保留缓存并返回错误（离线可用）。
    pub async fn refresh(&self, base_url: &str, device_token: &str) -> Result<OrgPolicy> {
        let url = format!("{}/v1/policies/effective", base_url.trim_end_matches('/'));
        let resp = reqwest::Client::new()
            .get(&url)
            .header("Authorization", format!("Bearer {device_token}"))
            .timeout(POLICY_REFRESH_TIMEOUT)
            .send()
            .await
            .map_err(|e| TransoraError::Config(format!("策略拉取失败: {e}")))?;
        if !resp.status().is_success() {
            return Err(TransoraError::Config(format!(
                "策略拉取失败: HTTP {}",
                resp.status()
            )));
        }
        let body = resp
            .text()
            .await
            .map_err(|e| TransoraError::Config(format!("策略拉取失败: {e}")))?;
        // 提取来源作用域（旧服务端无此字段 → None）
        let scope = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v["effective_scope"].as_str().map(str::to_string));
        let policy = OrgPolicy::from_json(&body)?;
        self.apply_with_scope(policy.clone(), scope)?;
        *self.last_refresh.write().unwrap() = Some(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
        );
        Ok(policy)
    }

    // ── 强制入口（未纳管 → no-op，行为与个人版一致） ──

    /// 传输任务强制校验（发送前调用）。
    pub fn enforce_transfer(&self, file_count: usize, max_file_bytes: u64) -> Result<()> {
        if !self.is_managed() {
            return Ok(());
        }
        self.current().check_transfer(file_count, max_file_bytes)
    }

    /// Relay 配置强制校验（设置 relay / 启动网络时调用）。
    pub fn enforce_relay(&self, relay_url: Option<&str>) -> Result<()> {
        if !self.is_managed() {
            return Ok(());
        }
        self.current().check_relay(relay_url)
    }

    /// 外部设备强制校验（发送目标 / 接收请求方）。
    pub fn enforce_external_device(&self, is_trusted: bool) -> Result<()> {
        if !self.is_managed() {
            return Ok(());
        }
        self.current().check_external_device(is_trusted)
    }

    /// 对端平台强制校验（发现/接收时）。
    pub fn enforce_platform(&self, platform: &str) -> Result<()> {
        if !self.is_managed() {
            return Ok(());
        }
        self.current().check_platform(platform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_policy_is_safe_and_permissive() {
        let p = OrgPolicy::default();
        assert!(p.relay_allowed);
        assert!(!p.external_devices);
        assert!(p.check_transfer(10, 1 << 20).is_ok());
        assert!(p.check_relay(Some("https://relay.example")).is_ok());
        // 默认不允许外部设备
        assert!(p.check_external_device(false).is_err());
        assert!(p.check_external_device(true).is_ok());
    }

    #[test]
    fn transfer_limits_enforced() {
        let p = OrgPolicy {
            max_files_per_task: 5,
            max_file_bytes: 1000,
            ..OrgPolicy::default()
        };
        assert!(p.check_transfer(5, 1000).is_ok());
        assert!(p.check_transfer(6, 1).is_err());
        assert!(p.check_transfer(1, 1001).is_err());
    }

    #[test]
    fn relay_policy_enforced() {
        let p = OrgPolicy {
            relay_allowed: false,
            ..OrgPolicy::default()
        };
        assert!(p.check_relay(Some("https://relay.example")).is_err());
        // 无 relay 时不受限（直连优先）
        assert!(p.check_relay(None).is_ok());

        let p2 = OrgPolicy {
            relay_urls: vec!["https://relay.corp.example".into()],
            ..OrgPolicy::default()
        };
        assert!(p2.check_relay(Some("https://relay.corp.example/x")).is_ok());
        assert!(p2.check_relay(Some("https://evil.example")).is_err());
    }

    #[test]
    fn platform_policy_enforced() {
        let p = OrgPolicy {
            allowed_platforms: vec!["windows".into(), "macos".into()],
            ..OrgPolicy::default()
        };
        assert!(p.check_platform("windows").is_ok());
        assert!(p.check_platform("Windows").is_ok());
        assert!(p.check_platform("android").is_err());
    }

    #[test]
    fn json_roundtrip_and_forward_compat() {
        let p = OrgPolicy::default();
        let json = serde_json::to_string(&p).unwrap();
        let back = OrgPolicy::from_json(&json).unwrap();
        assert_eq!(p, back);
        // 未知字段忽略（向前兼容）
        let with_extra = r#"{"version":1,"unknown_field":true,"relay_allowed":false}"#;
        let parsed = OrgPolicy::from_json(with_extra).unwrap();
        assert!(!parsed.relay_allowed);
        // 非法 JSON 明确报错
        assert!(OrgPolicy::from_json("{bad").is_err());
    }

    // ── PolicyManager ──

    #[test]
    fn manager_cache_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let m = PolicyManager::load_or_default(dir.path());
        assert_eq!(m.current(), OrgPolicy::default(), "无缓存 → 默认策略");
        assert_eq!(m.last_refresh(), None);

        let custom = OrgPolicy {
            relay_allowed: false,
            max_files_per_task: 7,
            ..OrgPolicy::default()
        };
        m.apply(custom).unwrap();
        assert_eq!(m.current().max_files_per_task, 7);

        // 重载读缓存
        let m2 = PolicyManager::load_or_default(dir.path());
        assert_eq!(m2.current().max_files_per_task, 7);
        assert!(dir.path().join("policy.json").exists());
    }

    #[test]
    fn manager_corrupt_cache_falls_back_to_default() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("policy.json"), "{corrupt").unwrap();
        let m = PolicyManager::load_or_default(dir.path());
        assert_eq!(
            m.current(),
            OrgPolicy::default(),
            "损坏缓存 → 默认策略（不 panic）"
        );
        assert!(!m.is_managed(), "损坏缓存视为未纳管");
    }

    #[test]
    fn manager_scope_capture_and_legacy_cache() {
        let dir = tempfile::tempdir().unwrap();
        let m = PolicyManager::load_or_default(dir.path());
        // apply 带作用域 → 缓存与读取均保留
        m.apply_with_scope(
            OrgPolicy {
                max_files_per_task: 9,
                ..OrgPolicy::default()
            },
            Some("group".into()),
        )
        .unwrap();
        assert_eq!(m.last_scope().as_deref(), Some("group"));
        let m2 = PolicyManager::load_or_default(dir.path());
        assert_eq!(m2.last_scope().as_deref(), Some("group"), "scope 持久化");
        assert_eq!(m2.current().max_files_per_task, 9);

        // 旧版纯策略缓存格式（无包装）→ 向后兼容加载，scope 为 None
        let dir2 = tempfile::tempdir().unwrap();
        std::fs::write(
            dir2.path().join("policy.json"),
            serde_json::to_string(&OrgPolicy::default()).unwrap(),
        )
        .unwrap();
        let m3 = PolicyManager::load_or_default(dir2.path());
        assert!(m3.is_managed(), "旧格式缓存仍视为已纳管");
        assert_eq!(m3.last_scope(), None, "旧格式无作用域");
    }

    #[test]
    fn enforce_noop_unmanaged_then_active_after_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let m = PolicyManager::load_or_default(dir.path());
        // 未纳管：一切放行（不改变个人版行为）
        assert!(m.enforce_transfer(1, u64::MAX).is_ok());
        assert!(m.enforce_relay(Some("https://evil.example")).is_ok());
        assert!(m.enforce_external_device(false).is_ok());
        assert!(m.enforce_platform("unknown-os").is_ok());
        assert!(!m.is_managed());

        // 纳管（模拟收到企业策略）：限制生效
        m.apply(OrgPolicy {
            max_file_bytes: 1000,
            relay_urls: vec!["https://relay.corp".into()],
            allowed_platforms: vec!["windows".into()],
            ..OrgPolicy::default()
        })
        .unwrap();
        assert!(m.is_managed());
        assert!(m.enforce_transfer(1, 1001).is_err());
        assert!(m.enforce_transfer(1, 1000).is_ok());
        assert!(m.enforce_relay(Some("https://evil.example")).is_err());
        assert!(m.enforce_relay(Some("https://relay.corp/x")).is_ok());
        assert!(m.enforce_platform("android").is_err());
        assert!(m.enforce_platform("WINDOWS").is_ok());

        // 缓存重载 → 仍纳管（离线不失效）
        let m2 = PolicyManager::load_or_default(dir.path());
        assert!(m2.is_managed());
        assert!(m2.enforce_transfer(1, 1001).is_err());
    }

    #[test]
    fn manager_refresh_updates_cache_and_keeps_on_failure() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let m = PolicyManager::load_or_default(dir.path());
            // 先放一份本地缓存作为基线
            m.apply(OrgPolicy {
                max_files_per_task: 7,
                ..OrgPolicy::default()
            })
            .unwrap();

            // 1) 服务器不可达 → Err 且缓存保留
            let dead = "http://127.0.0.1:1";
            assert!(m.refresh(dead, "tok").await.is_err());
            assert_eq!(m.current().max_files_per_task, 7, "失败保留缓存");

            // 2) HTTP 401 → Err 且缓存保留
            let srv401 = spawn_fake_server(401, r#"{"error":"unauthorized"}"#);
            assert!(m
                .refresh(&format!("http://127.0.0.1:{}", srv401), "bad")
                .await
                .is_err());
            assert_eq!(m.current().max_files_per_task, 7, "401 保留缓存");

            // 3) 200 + 合法 JSON → 更新缓存与 last_refresh（含 effective_scope 捕获）
            let body = serde_json::json!({
                "version": 1,
                "relay_allowed": false,
                "max_files_per_task": 99,
                "effective_scope": "group"
            })
            .to_string();
            let srv200 = spawn_fake_server(200, &body);
            let got = m
                .refresh(&format!("http://127.0.0.1:{}", srv200), "tok")
                .await
                .unwrap();
            assert!(!got.relay_allowed);
            assert_eq!(got.max_files_per_task, 99);
            assert_eq!(m.current().max_files_per_task, 99, "成功后缓存更新");
            assert_eq!(m.last_scope().as_deref(), Some("group"), "捕获生效作用域");
            assert!(m.last_refresh().is_some(), "成功后记录拉取时间");
            // 缓存文件也更新
            let m3 = PolicyManager::load_or_default(dir.path());
            assert_eq!(m3.current().max_files_per_task, 99);
        });
    }

    /// 极简假控制面：监听一次连接并返回固定 status/body 的 HTTP 响应，返回监听端口。
    fn spawn_fake_server(status: u16, body: &str) -> u16 {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let body = body.to_string();
        std::thread::spawn(move || {
            if let Ok((mut sock, _)) = listener.accept() {
                let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                let mut buf = [0u8; 4096];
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
