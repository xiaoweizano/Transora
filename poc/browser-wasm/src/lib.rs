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

/// 增量 SHA-256（大文件分块计算摘要；WebCrypto 无原生增量接口）。
#[wasm_bindgen]
pub struct JsSha256 {
    hasher: sha2::Sha256,
}

#[wasm_bindgen]
impl JsSha256 {
    #[wasm_bindgen(constructor)]
    pub fn new() -> JsSha256 {
        use sha2::Digest;
        JsSha256 {
            hasher: sha2::Sha256::new(),
        }
    }

    /// 追加一块数据。
    pub fn update(&mut self, chunk: &[u8]) {
        use sha2::Digest;
        self.hasher.update(chunk);
    }

    /// 完成并返回 hex 摘要（消费 hasher；再次 update 会得到空摘要，调用方不应复用）。
    pub fn finalize_hex(&mut self) -> String {
        use sha2::Digest;
        let hasher = std::mem::replace(&mut self.hasher, sha2::Sha256::new());
        hex::encode(hasher.finalize())
    }
}

impl Default for JsSha256 {
    fn default() -> Self {
        Self::new()
    }
}

fn js_err(msg: String) -> JsError {
    JsError::new(&msg)
}

/// 加入结果（握手成功后返回）。
#[wasm_bindgen]
pub struct BrowserSession {
    endpoint: Endpoint,
    conn: iroh::endpoint::Connection,
    session_id: String,
    desktop_name: String,
    /// 上传流状态（begin_upload 打开的 bi 流 + 任务 id）。
    upload_state: Option<UploadState>,
}

struct UploadState {
    send: iroh::endpoint::SendStream,
    recv: iroh::endpoint::RecvStream,
    task_id: String,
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
            upload_state: None,
        })
    }

    pub fn session_id(&self) -> String {
        self.session_id.clone()
    }

    pub fn desktop_name(&self) -> String {
        self.desktop_name.clone()
    }

    /// 开始上传：打开流、发 manifest、等接收方确认（大文件分块上传的第一步）。
    /// 一次会话内同时只支持一个上传任务。
    pub async fn begin_upload(
        &mut self,
        name: &str,
        sha256_hex: &str,
        size: u64,
    ) -> Result<(), JsError> {
        if self.upload_state.is_some() {
            return Err(js_err("已有上传进行中".into()));
        }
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
                "files": [{ "name": name, "size": size, "sha256": sha256_hex }],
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
        self.upload_state = Some(UploadState { send, recv });
        Ok(())
    }

    /// 上传一块数据（顺序追加；块大小任意，建议 64 KiB~1 MiB）。
    pub async fn upload_chunk(&mut self, chunk: &[u8]) -> Result<(), JsError> {
        let state = self
            .upload_state
            .as_mut()
            .ok_or_else(|| js_err("未开始上传".into()))?;
        state
            .send
            .write_all(chunk)
            .await
            .map_err(|e| js_err(format!("发送数据失败: {e}")))?;
        Ok(())
    }

    /// 结束上传：发送完毕、读校验结果。
    pub async fn finish_upload(&mut self) -> Result<bool, JsError> {
        let mut state = self
            .upload_state
            .take()
            .ok_or_else(|| js_err("未开始上传".into()))?;
        let _ = state.send.finish();
        let result_body = read_frame(&mut state.recv).await?;
        let result: serde_json::Value = serde_json::from_slice(&result_body)
            .map_err(|e| js_err(format!("结果解析失败: {e}")))?;
        Ok(result["v"]["verified"].as_bool().unwrap_or(false))
    }

    /// 上传一个文件（兼容接口：内部走 begin/chunk/finish 分块路径）。
    pub async fn upload(
        &mut self,
        name: &str,
        sha256_hex: &str,
        data: &[u8],
    ) -> Result<bool, JsError> {
        self.begin_upload(name, sha256_hex, data.len() as u64).await?;
        // 1 MiB 分块发送（wasm 内存友好；桌面端接收本就是流式）
        for chunk in data.chunks(1 << 20) {
            self.upload_chunk(chunk).await?;
        }
        self.finish_upload().await
    }

    pub fn close(&self) {
        self.conn.close(0u32.into(), b"browser-left");
    }
}

// ── 桌面 → 浏览器（接收，流式分块） ──

#[wasm_bindgen]
impl BrowserSession {
    /// 等待并接收桌面端发起的一个传输任务（流式分块交付给 JS，不整块驻留内存）。
    ///
    /// JS 回调：
    /// - `on_file_start(name: string, size: number)` — 每个文件开始；
    /// - `on_chunk(chunk: Uint8Array)` — 数据块（顺序追加；JS 可边收边写盘）；
    /// - `on_file_done(verified: boolean)` — 每个文件结束（SHA-256 校验结果）。
    ///
    /// 返回 false 表示会话已关闭。
    pub async fn receive_next(
        &self,
        on_file_start: js_sys::Function,
        on_chunk: js_sys::Function,
        on_file_done: js_sys::Function,
    ) -> Result<bool, JsError> {
        use sha2::Digest;
        let (mut send, mut recv) = match self.conn.accept_bi().await {
            Ok(s) => s,
            Err(_) => return Ok(false), // 会话已关闭
        };
        let manifest_body = read_frame(&mut recv).await?;
        let manifest: serde_json::Value = serde_json::from_slice(&manifest_body)
            .map_err(|e| js_err(format!("manifest 解析失败: {e}")))?;
        if manifest["t"].as_str() != Some("Manifest") {
            return Err(js_err("协议错误：期待 Manifest".into()));
        }
        let empty = Vec::new();
        let files = manifest["v"]["files"].as_array().unwrap_or(&empty);
        // 浏览器端同样不静默接收：由 JS 层调用前确认；此处直接接受
        // （Web 页面在 receive_next 前展示确认对话框）。
        let ack = serde_json::json!({ "t": "Ack", "v": { "accept": true, "reason": null, "resume": [] } });
        write_frame(&mut send, &serde_json::to_vec(&ack).unwrap()).await?;
        let call = |f: &js_sys::Function, args: &[JsValue]| -> Result<(), JsError> {
            let arr = js_sys::Array::new();
            for a in args {
                arr.push(a);
            }
            f.apply(&JsValue::NULL, &arr)
                .map(|_| ())
                .map_err(|e| js_err(format!("JS 回调失败: {e:?}")))
        };
        let mut buf = vec![0u8; 64 * 1024];
        for f in files {
            let name = f["name"].as_str().unwrap_or("unnamed").to_string();
            let size = f["size"].as_u64().unwrap_or(0);
            let expected = f["sha256"].as_str().unwrap_or_default().to_string();
            call(&on_file_start, &[name.into(), size.into()])?;
            let mut hasher = sha2::Sha256::new();
            let mut remaining = size;
            while remaining > 0 {
                let want = (buf.len() as u64).min(remaining) as usize;
                recv.read_exact(&mut buf[..want])
                    .await
                    .map_err(|e| js_err(format!("数据流中断: {e}")))?;
                hasher.update(&buf[..want]);
                call(&on_chunk, &[js_sys::Uint8Array::from(&buf[..want]).into()])?;
                remaining -= want as u64;
            }
            let verified = hex::encode(hasher.finalize()) == expected;
            call(&on_file_done, &[verified.into()])?;
        }
        // 等桌面端最终结果（以本地校验为准，此处仅确认协议完成）
        let _ = read_frame(&mut recv).await;
        Ok(true)
    }
}
