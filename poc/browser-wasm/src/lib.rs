//! V1.1 Spike B：iroh 浏览器端（wasm）可行性验证。
//!
//! 目标（11_TECH_SPIKES.md Spike B）：
//! 1. iroh 1.6 能否编译到 wasm32-unknown-unknown；
//! 2. 浏览器端 Endpoint 能否仅经 Relay（WebSocket）建立与设备的加密连接；
//! 3. 浏览器端身份与桌面端互通（同一 Ed25519 公钥体系）。
//!
//! 本 crate 仅用于验证，不进入正式工程。
//! 编译：cargo build --release --target wasm32-unknown-unknown
//! 绑定：wasm-bindgen --target web --out-dir pkg target/.../transora_browser_spike.wasm

use std::str::FromStr;

use wasm_bindgen::prelude::*;

use iroh::endpoint::presets;
use iroh::{Endpoint, RelayMap, RelayMode, RelayUrl, SecretKey};

const TRANSFER_ALPN: &[u8] = b"transora/transfer/1";

#[wasm_bindgen(start)]
pub fn start() {
    console_error_panic_hook::set_once();
    tracing_wasm::set_as_global_default();
    web_sys::console::log_1(&"Transora browser spike loaded".into());
}

/// 浏览器端设备身份（Ed25519，与桌面端同一体系；正式实现需持久化到 IndexedDB）。
#[wasm_bindgen]
pub struct BrowserIdentity {
    secret: SecretKey,
}

#[wasm_bindgen]
impl BrowserIdentity {
    /// 生成临时身份（正式实现：用户确认后持久化）。
    #[wasm_bindgen(constructor)]
    pub fn new() -> BrowserIdentity {
        BrowserIdentity {
            secret: SecretKey::generate(),
        }
    }

    /// 设备 ID（公钥，z-base-32）——与桌面端 EndpointId 同一格式。
    pub fn endpoint_id(&self) -> String {
        self.secret.public().to_string()
    }
}

impl Default for BrowserIdentity {
    fn default() -> Self {
        Self::new()
    }
}

/// 浏览器端 Endpoint：仅经 Relay（浏览器无 UDP 直连能力）。
#[wasm_bindgen]
pub struct BrowserEndpoint {
    endpoint: Endpoint,
}

#[wasm_bindgen]
impl BrowserEndpoint {
    /// 经指定 Relay 建立浏览器 Endpoint（relay URL 如 https://relay.example.com）。
    pub async fn connect_relay(relay_url: &str, identity: &BrowserIdentity) -> Result<BrowserEndpoint, JsError> {
        let url = RelayUrl::from_str(relay_url)
            .map_err(|e| JsError::new(&format!("Relay 地址非法: {e}")))?;
        let endpoint = Endpoint::builder(presets::Minimal)
            .secret_key(identity.secret.clone())
            .alpns(vec![TRANSFER_ALPN.to_vec()])
            .relay_mode(RelayMode::Custom(RelayMap::from(url)))
            .bind()
            .await
            .map_err(|e| JsError::new(&format!("Endpoint 创建失败: {e}")))?;
        Ok(BrowserEndpoint { endpoint })
    }

    /// 本端 EndpointId。
    pub fn endpoint_id(&self) -> String {
        self.endpoint.id().to_string()
    }

    /// 是否已连上 Relay（在线状态）。
    pub fn relay_urls(&self) -> Vec<String> {
        self.endpoint
            .addr()
            .relay_urls()
            .map(|u| u.to_string())
            .collect()
    }
}