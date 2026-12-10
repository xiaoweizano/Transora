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
const BROWSER_SESSION_ALPN: &[u8] = b"transora/browser-session/1";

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
// ── V1.1：浏览器临时会话（一次性邀请 → 上传） ──

/// 加入结果（握手成功后返回）。
#[wasm_bindgen]
pub struct BrowserSession {
    endpoint: Endpoint,
    conn: iroh::endpoint::Connection,
    session_id: String,
    desktop_name: String,
}

fn js_err(msg: String) -> JsError {
    JsError::new(&msg)
}

/// 写帧：4 字节大端长度 + body（与桌面端 protocol::encode 一致）。
async fn write_frame(
    send: &mut iroh::endpoint::SendStream,
    body: &[u8],
) -> Result<(), JsError> {
    send.write_all(&(body.len() as u32).to_be_bytes())
        .await
        .map_err(|e| js_err(format!("发送帧失败: {e}")))?;
    send.write_all(body)
        .await
        .map_err(|e| js_err(format!("发送帧失败: {e}")))?;
    Ok(())
}

/// 读帧（上限 1 MiB）。
async fn read_frame(recv: &mut iroh::endpoint::RecvStream) -> Result<Vec<u8>, JsError> {
    let mut len = [0u8; 4];
    recv.read_exact(&mut len)
        .await
        .map_err(|e| js_err(format!("读取帧失败: {e}")))?;
    let n = u32::from_be_bytes(len) as usize;
    if n > 1 << 20 {
        return Err(js_err("帧超长".into()));
    }
    let mut buf = vec![0u8; n];
    recv.read_exact(&mut buf)
        .await
        .map_err(|e| js_err(format!("读取帧失败: {e}")))?;
    Ok(buf)
}

#[wasm_bindgen]
impl BrowserSession {
    /// 经邀请加入桌面端：通过 Relay（浏览器无 UDP 直连）。
    /// 参数：桌面端 EndpointId、Relay URL、邀请 token。
    pub async fn join(
        identity: &BrowserIdentity,
        desktop_id: &str,
        relay_url: &str,
        token: &str,
    ) -> Result<BrowserSession, JsError> {
        let relay: RelayUrl = relay_url
            .parse()
            .map_err(|e| js_err(format!("Relay 地址非法: {e}")))?;
        let desktop_id: iroh::EndpointId = desktop_id
            .parse()
            .map_err(|e| js_err(format!("桌面端 ID 非法: {e}")))?;
        let endpoint = Endpoint::builder(presets::Minimal)
            .secret_key(identity.secret.clone())
            .alpns(vec![BROWSER_SESSION_ALPN.to_vec()])
            .relay_mode(RelayMode::Custom(RelayMap::from(relay.clone())))
            .bind()
            .await
            .map_err(|e| js_err(format!("Endpoint 创建失败: {e}")))?;
        let addr = iroh::EndpointAddr::from_parts(
            desktop_id,
            vec![iroh::TransportAddr::Relay(relay)],
        );
        let conn = endpoint
            .connect(addr, BROWSER_SESSION_ALPN)
            .await
            .map_err(|e| js_err(format!("连接失败: {e}")))?;
        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|e| js_err(format!("打开流失败: {e}")))?;
        // 握手：BrowserHello → SessionAck
        let browser = web_sys::window()
            .map(|w| w.navigator().user_agent().unwrap_or_default())
            .unwrap_or_else(|| "browser".into());
        let hello = serde_json::json!({ "token": token, "browser": browser });
        write_frame(&mut send, &serde_json::to_vec(&hello).unwrap()).await?;
        let ack_body = read_frame(&mut recv).await?;
        let ack: serde_json::Value = serde_json::from_slice(&ack_body)
            .map_err(|e| js_err(format!("应答解析失败: {e}")))?;
        if !ack["ok"].as_bool().unwrap_or(false) {
            let reason = ack["reason"].as_str().unwrap_or("邀请无效");
            return Err(js_err(reason.to_string()));
        }
        let _ = send.finish();
        Ok(BrowserSession {
            endpoint,
            conn,
            session_id: ack["session_id"].as_str().unwrap_or_default().to_string(),
            desktop_name: ack["desktop_name"].as_str().unwrap_or_default().to_string(),
        })
    }

    pub fn session_id(&self) -> String {
        self.session_id.clone()
    }

    pub fn desktop_name(&self) -> String {
        self.desktop_name.clone()
    }

    /// 上传一个文件（sha256_hex 由 JS 用 WebCrypto 计算后传入）。
    pub async fn upload(
        &self,
        name: &str,
        sha256_hex: &str,
        data: &[u8],
    ) -> Result<bool, JsError> {
        let (mut send, mut recv) = self
            .conn
            .open_bi()
            .await
            .map_err(|e| js_err(format!("打开流失败: {e}")))?;
        let task_id = format!("b-{}", js_sys::Date::now() as u64);
        let manifest = serde_json::json!({
            "t": "Manifest",
            "v": {
                "protocol_version": 1,
                "task_id": task_id,
                "files": [{ "name": name, "size": data.len() as u64, "sha256": sha256_hex }],
            }
        });
        write_frame(&mut send, &serde_json::to_vec(&manifest).unwrap()).await?;
        let ack_body = read_frame(&mut recv).await?;
        let ack: serde_json::Value = serde_json::from_slice(&ack_body)
            .map_err(|e| js_err(format!("应答解析失败: {e}")))?;
        if !ack["v"]["accept"].as_bool().unwrap_or(false) {
            return Err(js_err(
                ack["v"]["reason"].as_str().unwrap_or("接收方拒绝").to_string(),
            ));
        }
        send.write_all(data)
            .await
            .map_err(|e| js_err(format!("发送数据失败: {e}")))?;
        let _ = send.finish();
        let result_body = read_frame(&mut recv).await?;
        let result: serde_json::Value = serde_json::from_slice(&result_body)
            .map_err(|e| js_err(format!("结果解析失败: {e}")))?;
        Ok(result["v"]["verified"].as_bool().unwrap_or(false))
    }

    pub fn close(&self) {
        self.conn.close(0u32.into(), b"browser-left");
    }
}

// ── 桌面 → 浏览器（接收） ──

/// 接收到的文件（JS 通过 getter 取 name/data）。
#[wasm_bindgen]
pub struct ReceivedFile {
    name: String,
    verified: bool,
    data: Vec<u8>,
}

#[wasm_bindgen]
impl ReceivedFile {
    #[wasm_bindgen(getter)]
    pub fn name(&self) -> String { self.name.clone() }
    #[wasm_bindgen(getter)]
    pub fn verified(&self) -> bool { self.verified }
    /// 文件字节（JS 侧为 Uint8Array）。
    pub fn data(&self) -> Vec<u8> { self.data.clone() }
}

#[wasm_bindgen]
impl BrowserSession {
    /// 等待并接收桌面端发起的一个传输任务（单次调用完成整个任务）。
    /// 返回 None 表示会话已关闭。
    pub async fn receive_next(&self) -> Result<Option<Vec<ReceivedFile>>, JsError> {
        use sha2::Digest;
        let (mut send, mut recv) = match self.conn.accept_bi().await {
            Ok(s) => s,
            Err(_) => return Ok(None),
        };
        let manifest_body = read_frame(&mut recv).await?;
        let manifest: serde_json::Value = serde_json::from_slice(&manifest_body)
            .map_err(|e| js_err(format!("manifest 解析失败: {e}")))?;
        let empty = Vec::new();
        let files = manifest["v"]["files"].as_array().unwrap_or(&empty);
        if manifest["t"].as_str() != Some("Manifest") {
            return Err(js_err("协议错误：期待 Manifest".into()));
        }
        // 浏览器端同样不静默接收：由 JS 层调用前确认；此处直接接受
        // （Web 页面在 receive_next 前展示确认对话框）。
        let ack = serde_json::json!({ "t": "Ack", "v": { "accept": true, "reason": null, "resume": [] } });
        write_frame(&mut send, &serde_json::to_vec(&ack).unwrap()).await?;
        let mut out = Vec::with_capacity(files.len());
        for f in files {
            let name = f["name"].as_str().unwrap_or("unnamed").to_string();
            let size = f["size"].as_u64().unwrap_or(0);
            let expected = f["sha256"].as_str().unwrap_or_default().to_string();
            let mut hasher = sha2::Sha256::new();
            let mut data = Vec::with_capacity(size as usize);
            let mut remaining = size;
            let mut buf = vec![0u8; 64 * 1024];
            while remaining > 0 {
                let want = (buf.len() as u64).min(remaining) as usize;
                recv.read_exact(&mut buf[..want])
                    .await
                    .map_err(|e| js_err(format!("数据流中断: {e}")))?;
                hasher.update(&buf[..want]);
                data.extend_from_slice(&buf[..want]);
                remaining -= want as u64;
            }
            let got = hex::encode(hasher.finalize());
            out.push(ReceivedFile {
                name,
                verified: got == expected,
                data,
            });
        }
        // 等桌面端最终结果（以本地校验为准，此处仅确认协议完成）
        let _ = read_frame(&mut recv).await;
        Ok(Some(out))
    }
}
