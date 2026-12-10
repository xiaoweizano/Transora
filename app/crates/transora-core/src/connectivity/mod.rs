//! 连接层：设备发现、配对与 iroh Endpoint 管理。
//!
//! 本模块是 iroh 类型的唯一出口边界（ADR-0002）：其余模块不得直接依赖
//! iroh 类型，便于未来网络栈替换。

pub mod browser_session;
pub mod discovery;
pub mod pairing;
pub mod transfer;

use std::sync::{Arc, Mutex};

use crate::error::{Result, TransoraError};
use crate::identity::DeviceIdentity;
use iroh::endpoint::presets;
use iroh::{Endpoint, RelayMap, RelayMode, RelayUrl};

/// 连接管理器：持有 Endpoint 与发现/配对状态。
///
/// 生命周期：应用启动创建，退出关闭。所有网络会话经由此管理器。
pub struct ConnectionManager {
    identity: DeviceIdentity,
    endpoint: Endpoint,
    pairing: Mutex<pairing::PairingSession>,
}

impl ConnectionManager {
    /// 创建 Endpoint 并上线。
    ///
    /// `relay_url`：自托管 Relay 地址（Some = 启用兜底；None = 仅局域网直连）。
    pub async fn new(identity: DeviceIdentity, relay_url: Option<&str>) -> Result<Self> {
        let secret = identity.secret_key().clone();
        let mut builder = Endpoint::builder(presets::Minimal)
            .secret_key(secret)
            .alpns(vec![
                crate::TRANSFER_ALPN.to_vec(),
                crate::TRANSFER_V2_ALPN.to_vec(),
                pairing::PAIRING_ALPN.to_vec(),
                browser_session::BROWSER_SESSION_ALPN.to_vec(),
            ]);
        builder = match relay_url {
            Some(url) => {
                let url: RelayUrl = url
                    .parse()
                    .map_err(|_| TransoraError::Config(format!("Relay 地址非法: {url}")))?;
                builder.relay_mode(RelayMode::Custom(RelayMap::from(url)))
            }
            None => builder.relay_mode(RelayMode::Disabled),
        };
        let endpoint = builder
            .bind()
            .await
            .map_err(|e| TransoraError::Connection(format!("Endpoint 启动失败: {e}")))?;
        Ok(Self {
            identity,
            endpoint,
            pairing: Mutex::new(pairing::PairingSession::default()),
        })
    }

    pub fn identity(&self) -> &DeviceIdentity {
        &self.identity
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// 发起配对（生成展示码）。
    pub fn start_pairing(&self) -> pairing::PairingCode {
        self.pairing.lock().unwrap().start()
    }

    /// 处理远端配对请求（验证码），成功时返回 true。
    pub fn handle_pairing_request(&self, req: &pairing::PairRequest) -> pairing::PairResponse {
        self.pairing
            .lock()
            .unwrap()
            .handle_request(req, &self.identity)
    }

    /// 配对完成，清理会话（一次性）。
    pub fn finish_pairing(&self) {
        self.pairing.lock().unwrap().finish();
    }

    /// 关闭 Endpoint（应用退出时）。
    pub async fn shutdown(&self) {
        self.endpoint.close().await;
    }
}

/// 设备连接准入检查：撤销后不能建立新会话（05 安全）。
#[derive(Clone, Default)]
pub struct DeviceAllowList {
    trusted: Arc<Mutex<std::collections::HashSet<String>>>,
}

impl DeviceAllowList {
    pub fn load_trusted(device_ids: impl IntoIterator<Item = String>) -> Self {
        let set: std::collections::HashSet<_> = device_ids.into_iter().collect();
        Self {
            trusted: Arc::new(Mutex::new(set)),
        }
    }

    pub fn trust(&self, device_id: &str) {
        self.trusted.lock().unwrap().insert(device_id.to_string());
    }

    pub fn revoke(&self, device_id: &str) {
        self.trusted.lock().unwrap().remove(device_id);
    }

    pub fn is_trusted(&self, device_id: &str) -> bool {
        self.trusted.lock().unwrap().contains(device_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allow_list_trust_and_revoke() {
        let list = DeviceAllowList::load_trusted(["a".to_string(), "b".to_string()]);
        assert!(list.is_trusted("a"));
        list.revoke("a");
        assert!(!list.is_trusted("a"));
        assert!(list.is_trusted("b"));
        list.trust("c");
        assert!(list.is_trusted("c"));
    }
}

/// 建立传输连接：优先协议 v2（多流并发），对端不支持时自动回退 v1。
///
/// 返回 (连接, 实际协议)。旧版客户端只注册 v1 ALPN——直接连 v2 会被拒绝，
/// 因此回退是兼容性的必要条件（协议文档 §11 的 v1 保留策略在此落地）。
pub async fn connect_transfer(
    endpoint: &iroh::Endpoint,
    addr: iroh::EndpointAddr,
) -> Result<(iroh::endpoint::Connection, TransferVersion)> {
    match endpoint
        .connect(addr.clone(), crate::TRANSFER_V2_ALPN)
        .await
    {
        Ok(conn) => Ok((conn, TransferVersion::V2)),
        Err(_) => {
            let conn = endpoint
                .connect(addr, crate::TRANSFER_ALPN)
                .await
                .map_err(|e| {
                    TransoraError::Connection(format!("连接失败（v2 与 v1 均不可用）: {e}"))
                })?;
            Ok((conn, TransferVersion::V1))
        }
    }
}

/// 实际协商的传输协议版本。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum TransferVersion {
    V1,
    V2,
}

impl TransferVersion {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::V1 => "v1",
            Self::V2 => "v2",
        }
    }
}
