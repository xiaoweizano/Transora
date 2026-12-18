//! Transora FFI 层（V1.2 Android 复用路径）。
//!
//! 通过 UniFFI 把 transora-core 的能力暴露给 Kotlin：
//! - 身份（Ed25519，与桌面端同一体系）
//! - 局域网发现（签名广播）
//! - 配对（6 位码）
//! - 传输（发送/接收确认/校验/续传）
//! - 事件（JSON 队列，Kotlin 侧轮询）
//!
//! 设计取舍：
//! - 内部持有独立 tokio runtime（Android 侧无需管理）；
//! - 事件用 JSON 字符串队列轮询（避免复杂的回调接口）；
//! - 接收确认走「事件 + respond_incoming」（与桌面端 UI 弹窗语义一致，不静默接收）。
//!
//! 绑定生成（在无 DLP 环境或 CI）：
//! ```bash
//! cargo build -p transora-ffi
//! cargo run -p transora-ffi --bin uniffi-bindgen -- generate \
//!   --library target/debug/<libtransora_ffi.so|transora_ffi.dll> \
//!   --language kotlin --out-dir bindings
//! ```

uniffi::setup_scaffolding!();

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tokio::sync::oneshot;

use transora_core::connectivity::{self, discovery, pairing};
use transora_core::error::TransoraError;
use transora_core::identity::DeviceIdentity;
use transora_core::store::{devices, transfers};

/// 接收确认超时（与桌面端一致：60 秒无响应默认拒绝）。
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum FfiError {
    #[error("未启动：请先调用 start()")]
    NotStarted,
    #[error("身份错误: {reason}")]
    Identity { reason: String },
    #[error("连接错误: {reason}")]
    Connection { reason: String },
    #[error("传输失败: {reason}")]
    Transfer { reason: String },
    #[error("参数错误: {reason}")]
    InvalidArgument { reason: String },
}

impl From<TransoraError> for FfiError {
    fn from(e: TransoraError) -> Self {
        match &e {
            TransoraError::Connection(_) | TransoraError::Rejected { .. } => FfiError::Connection {
                reason: e.user_message(),
            },
            TransoraError::Config(_) => FfiError::Identity {
                reason: e.user_message(),
            },
            _ => FfiError::Transfer {
                reason: e.user_message(),
            },
        }
    }
}

/// 设备身份（展示给 UI）。
#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiIdentity {
    pub device_id: String,
    pub display_name: String,
    pub fingerprint: String,
}

/// 设备（列表行）。
#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiDevice {
    pub device_id: String,
    pub display_name: String,
    pub platform: Option<String>,
    pub trusted: bool,
    /// 是否在最近广播中出现（在线）
    pub online: bool,
}

/// 发送结果。
#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiTaskOutcome {
    pub task_id: String,
    pub verified: bool,
    pub connection: String,
}

struct Inner {
    identity: DeviceIdentity,
    db_path: PathBuf,
    receive_dir: Mutex<PathBuf>,
    allow_list: connectivity::DeviceAllowList,
    manager: OnceLock<Arc<connectivity::ConnectionManager>>,
    discovered: Mutex<HashMap<String, SocketAddr>>,
    pending: Mutex<HashMap<u32, oneshot::Sender<u8>>>,
    next_request: AtomicU32,
    events: Mutex<Vec<String>>,
    pairing: Mutex<pairing::PairingSession>,
    active_sends: Mutex<HashMap<String, iroh::endpoint::Connection>>,
    send_paths: Mutex<HashMap<String, Vec<String>>>,
    runtime: tokio::runtime::Runtime,
}

impl Inner {
    fn db(&self) -> transora_core::error::Result<rusqlite_db::Connection> {
        transora_core::store::open(&self.db_path)
    }

    fn emit(&self, kind: &str, payload: serde_json::Value) {
        let mut ev = payload;
        if let Some(obj) = ev.as_object_mut() {
            obj.insert("kind".into(), kind.into());
        }
        self.events.lock().unwrap().push(ev.to_string());
    }
}

/// rusqlite 别名（避免顶层 use 未使用告警）。
mod rusqlite_db {
    pub use rusqlite::Connection;
}

/// Transora 核心（Android 单实例）。
#[derive(uniffi::Object)]
pub struct TransoraCore {
    inner: Arc<Inner>,
}

#[uniffi::export(async_runtime = "tokio")]
impl TransoraCore {
    /// 初始化：加载/生成设备身份、打开数据库。
    #[uniffi::constructor]
    pub fn new(data_dir: String) -> Result<Arc<Self>, FfiError> {
        let dir = PathBuf::from(&data_dir);
        std::fs::create_dir_all(&dir).map_err(|e| FfiError::Identity {
            reason: format!("无法创建数据目录: {e}"),
        })?;
        let identity = match DeviceIdentity::load_from_dir(&dir).map_err(FfiError::from)? {
            Some(id) => id,
            None => {
                let id = DeviceIdentity::generate(hostname());
                id.save_to_dir(&dir).map_err(FfiError::from)?;
                id
            }
        };
        let db_path = dir.join("transora.db");
        let receive_dir = dir.join("received");
        std::fs::create_dir_all(&receive_dir).map_err(|e| FfiError::Identity {
            reason: format!("无法创建接收目录: {e}"),
        })?;
        let db = transora_core::store::open(&db_path).map_err(FfiError::from)?;
        let allow_list = connectivity::DeviceAllowList::load_trusted(
            devices::trusted_ids(&db).map_err(FfiError::from)?,
        );
        drop(db);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| FfiError::Identity {
                reason: format!("运行时创建失败: {e}"),
            })?;
        Ok(Arc::new(TransoraCore {
            inner: Arc::new(Inner {
                identity,
                db_path,
                receive_dir: Mutex::new(receive_dir),
                allow_list,
                manager: OnceLock::new(),
                discovered: Mutex::new(HashMap::new()),
                pending: Mutex::new(HashMap::new()),
                next_request: AtomicU32::new(1),
                events: Mutex::new(Vec::new()),
                pairing: Mutex::new(pairing::PairingSession::default()),
                active_sends: Mutex::new(HashMap::new()),
                send_paths: Mutex::new(HashMap::new()),
                runtime,
            }),
        }))
    }

    /// 启动网络层（Endpoint + 发现 + 接受循环）。`relay_url` 为 None 时仅局域网。
    pub async fn start(&self, relay_url: Option<String>) -> Result<(), FfiError> {
        let inner = self.inner.clone();
        let manager =
            connectivity::ConnectionManager::new(inner.identity.clone(), relay_url.as_deref())
                .await
                .map_err(FfiError::from)?;
        let manager = Arc::new(manager);
        if inner.manager.set(manager.clone()).is_err() {
            return Err(FfiError::InvalidArgument {
                reason: "已启动".into(),
            });
        }
        let port = manager
            .endpoint()
            .addr()
            .ip_addrs()
            .next()
            .map(|a| a.port())
            .unwrap_or(0);
        // 发现循环
        let inner_disc = inner.clone();
        inner.runtime.spawn(async move {
            discovery_loop(inner_disc, port).await;
        });
        // 接受循环
        let inner_accept = inner.clone();
        let manager_accept = manager.clone();
        inner.runtime.spawn(async move {
            accept_loop(inner_accept, manager_accept).await;
        });
        Ok(())
    }

    /// 本机身份。
    pub fn identity(&self) -> FfiIdentity {
        FfiIdentity {
            device_id: self.inner.identity.device_id().to_string(),
            display_name: self.inner.identity.display_name().to_string(),
            fingerprint: self.inner.identity.fingerprint(),
        }
    }

    /// 已知设备列表（含在线状态）。
    pub fn list_devices(&self) -> Result<Vec<FfiDevice>, FfiError> {
        let db = self.inner.db().map_err(FfiError::from)?;
        let list = devices::list(&db).map_err(FfiError::from)?;
        let discovered = self.inner.discovered.lock().unwrap();
        Ok(list
            .into_iter()
            .map(|d| FfiDevice {
                display_name: d.display_name,
                platform: d.platform,
                trusted: d.trusted,
                online: discovered.contains_key(&d.device_id),
                device_id: d.device_id,
            })
            .collect())
    }

    /// 生成配对码（展示给用户）。
    pub fn start_pairing(&self) -> String {
        self.inner.pairing.lock().unwrap().start().as_str()
    }

    /// 作为请求方配对（连接对端并提交码）。成功时双方互信。
    pub async fn pair_with(&self, device_id: String, code: String) -> Result<bool, FfiError> {
        let inner = self.inner.clone();
        let manager = inner.manager.get().cloned().ok_or(FfiError::NotStarted)?;
        let remote: iroh::EndpointId =
            device_id.parse().map_err(|_| FfiError::InvalidArgument {
                reason: format!("设备 ID 非法: {device_id}"),
            })?;
        let mut addrs = Vec::new();
        if let Some(sa) = inner.discovered.lock().unwrap().get(&device_id).copied() {
            addrs.push(iroh::TransportAddr::Ip(sa));
        }
        let addr = iroh::EndpointAddr::from_parts(remote, addrs);
        let conn = manager
            .endpoint()
            .connect(addr, pairing::PAIRING_ALPN)
            .await
            .map_err(|e| FfiError::Connection {
                reason: format!("连接失败: {e}"),
            })?;
        let (mut send, mut recv) = conn.open_bi().await.map_err(|e| FfiError::Connection {
            reason: format!("打开流失败: {e}"),
        })?;
        let req = pairing::PairRequest {
            code,
            display_name: inner.identity.display_name().to_string(),
            platform: pairing::current_platform().to_string(),
        };
        let body = serde_json::to_vec(&req).map_err(|e| FfiError::Transfer {
            reason: e.to_string(),
        })?;
        write_frame(&mut send, &body).await?;
        let resp_body = read_frame(&mut recv).await?;
        let resp: pairing::PairResponse =
            serde_json::from_slice(&resp_body).map_err(|e| FfiError::Transfer {
                reason: format!("应答解析失败: {e}"),
            })?;
        if resp.accepted {
            let db = inner.db().map_err(FfiError::from)?;
            devices::upsert(&db, &device_id, &resp.display_name, &resp.platform)
                .map_err(FfiError::from)?;
            devices::set_trusted(&db, &device_id, true).map_err(FfiError::from)?;
            inner.allow_list.trust(&device_id);
            inner.emit(
                "device-paired",
                serde_json::json!({
                    "device_id": device_id,
                    "display_name": resp.display_name,
                }),
            );
        }
        Ok(resp.accepted)
    }

    /// 发送文件/文件夹到设备。
    pub async fn send_files(
        &self,
        device_id: String,
        paths: Vec<String>,
    ) -> Result<FfiTaskOutcome, FfiError> {
        let inner = self.inner.clone();
        let manager = inner.manager.get().cloned().ok_or(FfiError::NotStarted)?;
        let remote: iroh::EndpointId =
            device_id.parse().map_err(|_| FfiError::InvalidArgument {
                reason: format!("设备 ID 非法: {device_id}"),
            })?;
        let mut addrs = Vec::new();
        if let Some(sa) = inner.discovered.lock().unwrap().get(&device_id).copied() {
            addrs.push(iroh::TransportAddr::Ip(sa));
        }
        let addr = iroh::EndpointAddr::from_parts(remote, addrs);
        let task_id = format!(
            "t-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        );
        let input: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
        let files = transora_core::transfer::expand_send_paths(&input).map_err(FfiError::from)?;
        {
            let db = inner.db().map_err(FfiError::from)?;
            let records: Vec<transfers::FileRecord> = files
                .iter()
                .map(|(p, name)| {
                    let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
                    transfers::FileRecord {
                        name: name.clone(),
                        size,
                        sha256: String::new(),
                        source_path: Some(p.display().to_string()),
                    }
                })
                .collect();
            let _ = transfers::record_task(&db, &task_id, "send", &device_id, "远端设备", &records);
        }
        let conn = manager
            .endpoint()
            .connect(addr, transora_core::TRANSFER_V2_ALPN)
            .await
            .map_err(|e| FfiError::Connection {
                reason: format!("连接失败: {e}"),
            })?;
        inner
            .active_sends
            .lock()
            .unwrap()
            .insert(task_id.clone(), conn.clone());
        inner
            .send_paths
            .lock()
            .unwrap()
            .insert(task_id.clone(), paths.clone());
        let audit_count = files.len() as u32;
        let audit_bytes: u64 = files
            .iter()
            .map(|(p, _)| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
            .sum();
        let inner_ev = inner.clone();
        let result = connectivity::transfer::run_send_v2(&conn, &task_id, files, move |p| {
            inner_ev.emit(
                "transfer-progress",
                serde_json::json!({
                    "task_id": p.task_id,
                    "file_name": p.file_name,
                    "done_bytes": p.done_bytes,
                    "total_bytes": p.total_bytes,
                }),
            );
        })
        .await;
        inner.active_sends.lock().unwrap().remove(&task_id);
        match result {
            Ok(outcome) => {
                let db = inner.db().map_err(FfiError::from)?;
                let _ = transfers::finish_task(
                    &db,
                    &outcome.task_id,
                    outcome.verified,
                    None,
                    &outcome.connection,
                );
                inner.emit(
                    "transfer-done",
                    serde_json::json!({
                        "task_id": outcome.task_id,
                        "direction": "send",
                        "ok": outcome.verified,
                        "peer": device_id,
                        "bytes": audit_bytes,
                        "file_count": audit_count,
                        "connection": outcome.connection,
                    }),
                );
                Ok(FfiTaskOutcome {
                    task_id: outcome.task_id,
                    verified: outcome.verified,
                    connection: outcome.connection,
                })
            }
            Err(e) => {
                let db = inner.db().ok();
                if let Some(db) = db {
                    let kind = connectivity::transfer::connection_kind(&conn);
                    let _ = transfers::finish_task(&db, &task_id, false, Some(&e), &kind);
                }
                inner.emit(
                    "transfer-done",
                    serde_json::json!({
                        "task_id": task_id,
                        "direction": "send",
                        "ok": false,
                        "peer": device_id,
                        "bytes": audit_bytes,
                        "file_count": audit_count,
                        "connection": "unknown",
                    }),
                );
                Err(FfiError::from(e))
            }
        }
    }

    /// 用户对接收请求的响应（decision：0=拒绝 1=覆盖接受 2=重命名接受）。
    pub fn respond_incoming(&self, request_id: u32, decision: u8) -> bool {
        if let Some(tx) = self.inner.pending.lock().unwrap().remove(&request_id) {
            tx.send(decision).is_ok()
        } else {
            false
        }
    }

    /// 取消发送任务（关闭连接；接收端保留 .part，重试可续传）。
    pub fn cancel_transfer(&self, task_id: String) -> bool {
        let conn = self.inner.active_sends.lock().unwrap().remove(&task_id);
        match conn {
            Some(conn) => {
                conn.close(0u32.into(), b"cancelled");
                true
            }
            None => false,
        }
    }

    /// 取发送任务记录的源路径（重试用；去重保序）。
    pub fn get_retry_paths(&self, task_id: String) -> Vec<String> {
        let s = self.inner.clone();
        if let Ok(db) = s.db() {
            if let Ok(paths) = transfers::retry_paths(&db, &task_id) {
                if !paths.is_empty() {
                    return paths;
                }
            }
        }
        let paths = s
            .send_paths
            .lock()
            .unwrap()
            .get(&task_id)
            .cloned()
            .unwrap_or_default();
        paths
    }

    /// 取出并清空事件队列（JSON 字符串数组）。
    pub fn take_events(&self) -> Vec<String> {
        std::mem::take(&mut *self.inner.events.lock().unwrap())
    }

    /// 修改接收目录。
    pub fn set_receive_dir(&self, path: String) -> Result<(), FfiError> {
        let p = PathBuf::from(&path);
        std::fs::create_dir_all(&p).map_err(|e| FfiError::InvalidArgument {
            reason: format!("目录不可用: {e}"),
        })?;
        *self.inner.receive_dir.lock().unwrap() = p;
        Ok(())
    }

    /// 撤销设备信任（撤销后新会话拒绝）。
    pub fn revoke_device(&self, device_id: String) -> Result<bool, FfiError> {
        let db = self.inner.db().map_err(FfiError::from)?;
        let removed = devices::set_trusted(&db, &device_id, false).map_err(FfiError::from)?;
        self.inner.allow_list.revoke(&device_id);
        Ok(removed)
    }

    /// 传输历史（最近 N 条，JSON）。
    pub fn list_transfers(&self, limit: u32) -> Result<Vec<String>, FfiError> {
        let db = self.inner.db().map_err(FfiError::from)?;
        let list = transfers::list_recent(&db, limit as usize).map_err(FfiError::from)?;
        Ok(list.into_iter().map(|v| v.to_string()).collect())
    }

    /// 关闭网络层。
    pub async fn shutdown(&self) {
        if let Some(m) = self.inner.manager.get() {
            m.shutdown().await;
        }
    }
}

// ── 内部循环 ──

async fn discovery_loop(inner: Arc<Inner>, quic_port: u16) {
    let Ok(bsock) = discovery::open_broadcast_socket() else {
        return;
    };
    let Ok(lsock) = discovery::open_listen_socket() else {
        return;
    };
    loop {
        if let Ok(packet) =
            discovery::build_announce(&inner.identity, pairing::current_platform(), quic_port)
        {
            let _ = discovery::send_broadcast(&bsock, &packet);
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        while tokio::time::Instant::now() < deadline {
            let Ok(sock) = lsock.try_clone() else { break };
            let poll = tokio::task::spawn_blocking(move || {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                discovery::poll_announce(&sock, now)
            })
            .await;
            if let Ok(Ok(Some(d))) = poll {
                if d.payload.device_id != inner.identity.device_id().to_string() {
                    inner.discovered.lock().unwrap().insert(
                        d.payload.device_id.clone(),
                        SocketAddr::new(d.source_ip, d.payload.quic_port),
                    );
                    if let Ok(db) = inner.db() {
                        let _ = devices::upsert(
                            &db,
                            &d.payload.device_id,
                            &d.payload.display_name,
                            &d.payload.platform,
                        );
                    }
                    inner.emit(
                        "device-discovered",
                        serde_json::json!({
                            "device_id": d.payload.device_id,
                            "display_name": d.payload.display_name,
                            "platform": d.payload.platform,
                        }),
                    );
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

async fn accept_loop(inner: Arc<Inner>, manager: Arc<connectivity::ConnectionManager>) {
    let endpoint = manager.endpoint().clone();
    while let Some(incoming) = endpoint.accept().await {
        let Ok(accepting) = incoming.accept() else {
            continue;
        };
        let inner2 = inner.clone();
        let manager2 = manager.clone();
        inner.runtime.spawn(async move {
            let Ok(conn) = accepting.await else { return };
            let alpn = conn.alpn().to_vec();
            if alpn == pairing::PAIRING_ALPN {
                handle_pairing(inner2, manager2, conn).await;
            } else if alpn == transora_core::TRANSFER_V2_ALPN {
                handle_transfer(inner2, conn, true).await;
            } else if alpn == transora_core::TRANSFER_ALPN {
                handle_transfer(inner2, conn, false).await;
            }
        });
    }
}

async fn handle_pairing(
    inner: Arc<Inner>,
    manager: Arc<connectivity::ConnectionManager>,
    conn: iroh::endpoint::Connection,
) {
    let remote = conn.remote_id().to_string();
    let Ok((mut send, mut recv)) = conn.accept_bi().await else {
        return;
    };
    let Ok(body) = read_frame(&mut recv).await else {
        return;
    };
    let Ok(req) = serde_json::from_slice::<pairing::PairRequest>(&body) else {
        return;
    };
    let resp = inner
        .pairing
        .lock()
        .unwrap()
        .handle_request(&req, &inner.identity);
    let accepted = resp.accepted;
    let resp_body = serde_json::to_vec(&resp).unwrap_or_default();
    let _ = write_frame(&mut send, &resp_body).await;
    if accepted {
        inner.pairing.lock().unwrap().finish();
        if let Ok(db) = inner.db() {
            let _ = devices::upsert(&db, &remote, &req.display_name, &req.platform);
            let _ = devices::set_trusted(&db, &remote, true);
        }
        inner.allow_list.trust(&remote);
        inner.emit(
            "device-paired",
            serde_json::json!({
                "device_id": remote,
                "display_name": req.display_name,
            }),
        );
    }
    let _ = manager;
}

async fn handle_transfer(inner: Arc<Inner>, conn: iroh::endpoint::Connection, v2: bool) {
    let remote = conn.remote_id().to_string();
    let receive_dir = inner.receive_dir.lock().unwrap().clone();
    let (request_id, rx) = {
        let (tx, rx) = oneshot::channel();
        let id = inner.next_request.fetch_add(1, Ordering::SeqCst);
        inner.pending.lock().unwrap().insert(id, tx);
        (id, rx)
    };
    let inner_decide = inner.clone();
    let remote_decide = remote.clone();
    let decide = move |ctx: transora_core::connectivity::transfer::IncomingContext| {
        let inner = inner_decide.clone();
        let remote = remote_decide.clone();
        Box::pin(async move {
            let total: u64 = ctx.manifest.files.iter().map(|f| f.size).sum();
            inner.emit(
                "incoming-request",
                serde_json::json!({
                    "request_id": request_id,
                    "remote_device_id": remote,
                    "task_id": ctx.manifest.task_id,
                    "total_bytes": total,
                    "file_count": ctx.manifest.files.len(),
                    "resumed_bytes": ctx.resume.iter().map(|r| r.offset).sum::<u64>(),
                    "conflicts": ctx.conflicts,
                }),
            );
            use transora_core::connectivity::transfer::AcceptPolicy;
            match tokio::time::timeout(REQUEST_TIMEOUT, rx).await {
                Ok(Ok(1)) => AcceptPolicy::Accept,
                Ok(Ok(2)) => AcceptPolicy::RenameNew,
                _ => AcceptPolicy::Reject,
            }
        })
            as std::pin::Pin<
                Box<
                    dyn std::future::Future<
                            Output = transora_core::connectivity::transfer::AcceptPolicy,
                        > + Send,
                >,
            >
    };
    let inner_done = inner.clone();
    let result = if v2 {
        connectivity::transfer::run_recv_v2(&conn, &receive_dir, decide).await
    } else {
        connectivity::transfer::run_recv(&conn, &receive_dir, decide).await
    };
    inner.pending.lock().unwrap().remove(&request_id);
    match result {
        Ok((outcome, received)) => {
            if let Ok(db) = inner_done.db() {
                let records: Vec<transfers::FileRecord> = outcome
                    .files
                    .iter()
                    .map(|f| transfers::FileRecord {
                        name: f.name.clone(),
                        size: f.size,
                        sha256: f.sha256.clone(),
                        source_path: None,
                    })
                    .collect();
                let _ = transfers::record_task(
                    &db,
                    &outcome.task_id,
                    "recv",
                    &remote,
                    "远端设备",
                    &records,
                );
                let _ =
                    transfers::finish_task(&db, &outcome.task_id, true, None, &outcome.connection);
            }
            inner_done.emit(
                "transfer-done",
                serde_json::json!({
                    "task_id": outcome.task_id,
                    "direction": "recv",
                    "ok": true,
                    "received_paths": received,
                    "peer": remote,
                    "bytes": outcome.files.iter().map(|f| f.size).sum::<u64>(),
                    "file_count": outcome.files.len() as u32,
                    "connection": outcome.connection,
                }),
            );
        }
        Err(e) => {
            inner_done.emit(
                "transfer-error",
                serde_json::json!({
                    "remote": remote,
                    "error_kind": e.kind(),
                }),
            );
        }
    }
}

// ── 帧编解码（与桌面/浏览器协议一致） ──

async fn write_frame(send: &mut iroh::endpoint::SendStream, body: &[u8]) -> Result<(), FfiError> {
    send.write_all(&(body.len() as u32).to_be_bytes())
        .await
        .map_err(|e| FfiError::Connection {
            reason: format!("发送失败: {e}"),
        })?;
    send.write_all(body)
        .await
        .map_err(|e| FfiError::Connection {
            reason: format!("发送失败: {e}"),
        })?;
    Ok(())
}

async fn read_frame(recv: &mut iroh::endpoint::RecvStream) -> Result<Vec<u8>, FfiError> {
    let mut len = [0u8; 4];
    recv.read_exact(&mut len)
        .await
        .map_err(|e| FfiError::Connection {
            reason: format!("读取失败: {e}"),
        })?;
    let n = u32::from_be_bytes(len) as usize;
    if n > 1 << 20 {
        return Err(FfiError::Connection {
            reason: "帧超长".into(),
        });
    }
    let mut buf = vec![0u8; n];
    recv.read_exact(&mut buf)
        .await
        .map_err(|e| FfiError::Connection {
            reason: format!("读取失败: {e}"),
        })?;
    Ok(buf)
}

fn hostname() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "Transora 设备".into())
}

// ── 企业策略（V2.0）：FFI 门面（Android 端消费同一 PolicyManager） ──

/// 企业策略摘要（展示用；完整策略以 JSON 字符串传递，避免绑定层字段漂移）。
#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiPolicyInfo {
    /// 是否已纳管（收到过企业策略；未纳管时所有强制入口放行）
    pub managed: bool,
    /// 最近一次成功拉取的 Unix 秒（0 = 从未拉取）
    pub last_refresh: u64,
    /// 生效策略来源（org|group|device；空 = 旧缓存/未知）
    pub scope: String,
    /// 策略 JSON（与控制面 `/v1/policies/effective` 同构）
    pub policy_json: String,
}

/// 策略管理器（Android 侧经 FFI 使用；缓存位置与桌面端一致）。
#[derive(uniffi::Object)]
pub struct FfiPolicyManager {
    manager: transora_core::policy::PolicyManager,
    /// 设备所属分组（控制面同步；解锁后访问）。
    groups: Mutex<Vec<(String, String)>>,
    /// 企业审计（V2.0）：纳管状态下的最小元数据事件队列。
    audit: Arc<transora_core::audit::AuditQueue>,
    /// 审计上报凭证（base, token）；未配置则不上报。
    audit_creds: Mutex<Option<(String, String)>>,
    /// 独立的 tokio runtime（后台 flush 用；Android 侧无需管理）。
    runtime: tokio::runtime::Runtime,
}

#[uniffi::export(async_runtime = "tokio")]
impl FfiPolicyManager {
    /// 加载数据目录内的策略缓存（无缓存 → 默认策略且未纳管）。
    #[uniffi::constructor]
    pub fn new(data_dir: String) -> Result<Arc<Self>, FfiError> {
        let dir = PathBuf::from(&data_dir);
        std::fs::create_dir_all(&dir).map_err(|e| FfiError::Identity {
            reason: format!("无法创建数据目录: {e}"),
        })?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| FfiError::Identity {
                reason: format!("运行时创建失败: {e}"),
            })?;
        Ok(Arc::new(FfiPolicyManager {
            manager: transora_core::policy::PolicyManager::load_or_default(&dir),
            groups: Mutex::new(Vec::new()),
            audit: Arc::new(transora_core::audit::AuditQueue::new()),
            audit_creds: Mutex::new(None),
            runtime,
        }))
    }

    /// 当前策略摘要。
    pub fn info(&self) -> FfiPolicyInfo {
        let policy = self.manager.current();
        FfiPolicyInfo {
            managed: self.manager.is_managed(),
            last_refresh: self.manager.last_refresh().unwrap_or(0),
            scope: self.manager.last_scope().unwrap_or_default(),
            policy_json: serde_json::to_string(&policy).unwrap_or_else(|_| "{}".into()),
        }
    }

    /// 从控制面拉取策略（失败保留缓存并返回错误——离线可用）。
    pub async fn refresh(
        &self,
        base_url: String,
        device_token: String,
    ) -> Result<FfiPolicyInfo, FfiError> {
        self.manager
            .refresh(&base_url, &device_token)
            .await
            .map_err(FfiError::from)?;
        // 同步所属分组（失败不影响策略生效，保留旧值）
        let _ = self
            .sync_groups(base_url.clone(), device_token.clone())
            .await;
        Ok(self.info())
    }

    /// 同步设备所属分组（控制面 `GET /v1/groups/effective`）。
    /// 返回同步到的分组数；失败保留旧值并返回错误。
    pub async fn sync_groups(
        &self,
        base_url: String,
        device_token: String,
    ) -> Result<u32, FfiError> {
        #[derive(serde::Deserialize)]
        struct GroupBrief {
            id: String,
            name: String,
        }
        let url = format!("{}/v1/groups/effective", base_url.trim_end_matches('/'));
        let resp = reqwest::Client::new()
            .get(&url)
            .header("Authorization", format!("Bearer {device_token}"))
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(|e| FfiError::Connection {
                reason: format!("分组同步失败: {e}"),
            })?;
        if !resp.status().is_success() {
            return Err(FfiError::Connection {
                reason: format!("分组同步失败: HTTP {}", resp.status()),
            });
        }
        let groups: Vec<GroupBrief> = resp.json().await.map_err(|e| FfiError::Connection {
            reason: format!("分组响应解析失败: {e}"),
        })?;
        let count = groups.len() as u32;
        *self.groups.lock().unwrap() = groups.into_iter().map(|g| (g.id, g.name)).collect();
        Ok(count)
    }

    /// 所属分组名列表（空 = 不同步或未分组）。
    pub fn group_names(&self) -> Vec<String> {
        self.groups
            .lock()
            .unwrap()
            .iter()
            .map(|(_, name)| name.clone())
            .collect()
    }

    /// 配置审计上报凭证（Android 侧启动时用持久化值调用；未配置则不记事件）。
    pub fn configure_audit(&self, base_url: String, device_token: String) {
        let base = base_url.trim().to_string();
        let token = device_token.trim().to_string();
        if base.is_empty() || token.is_empty() {
            *self.audit_creds.lock().unwrap() = None;
            return;
        }
        *self.audit_creds.lock().unwrap() = Some((base, token));
    }

    /// 记录一次传输完成事件并后台上报（纳管且已配置凭证才生效；失败保留队列）。
    pub fn record_transfer(
        &self,
        peer: String,
        direction: String,
        bytes: u64,
        file_count: u32,
        result: String,
        connection: String,
    ) {
        if !self.manager.is_managed() {
            return;
        }
        let Some((base, token)) = self.audit_creds.lock().unwrap().clone() else {
            return;
        };
        // 服务端以设备 token 的归属覆盖 actor 字段（见 control-plane reportAudit），
        // 客户端这里的 actor 仅作占位。
        let event = transora_core::audit::AuditEvent::new(
            "android",
            &peer,
            &direction,
            bytes,
            file_count,
            &result,
            &connection,
        );
        self.audit.record(event);
        let audit = self.audit.clone();
        self.runtime.spawn(async move {
            if let Err(e) = audit.flush(&base, &token).await {
                tracing::debug!(error_kind = "audit", "审计上报暂未成功（保留队列）: {e}");
            }
        });
    }

    /// 本地强制校验：返回被拒绝的原因，空字符串表示允许（未纳管时恒为空）。
    /// kotlin 侧在发送/接收前调用，服务端不可绕过。
    pub fn check_transfer(&self, file_count: u64, max_file_bytes: u64) -> String {
        self.manager
            .enforce_transfer(file_count as usize, max_file_bytes)
            .err()
            .map(|e| e.user_message())
            .unwrap_or_default()
    }

    /// Relay 地址校验（空字符串 = 未配置）。
    pub fn check_relay(&self, relay_url: String) -> String {
        let r = if relay_url.trim().is_empty() {
            None
        } else {
            Some(relay_url.trim())
        };
        self.manager
            .enforce_relay(r)
            .err()
            .map(|e| e.user_message())
            .unwrap_or_default()
    }

    /// 外部设备校验（is_trusted = 是否已配对）。
    pub fn check_external_device(&self, is_trusted: bool) -> String {
        self.manager
            .enforce_external_device(is_trusted)
            .err()
            .map(|e| e.user_message())
            .unwrap_or_default()
    }
}
