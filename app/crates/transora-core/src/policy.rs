//! 企业策略（V2.0 前置）：本地强制执行企业下发的策略。
//!
//! 设计（docs/design/control-plane.md §4）：
//! - 控制面下发 `OrgPolicy`（JSON），客户端**本地强制执行**（离线可用）；
//! - 企业策略优先于用户设置；**不提供旁路开关**（CLAUDE.md 不可违反约束）；
//! - 本模块仅做校验（纯函数），网络拉取/持久化由上层负责。

use serde::{Deserialize, Serialize};

use crate::error::{Result, TransoraError};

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
}
