//! Transora 桌面壳入口。
//!
//! 壳只做桥接：身份/传输/存储/连接逻辑都在 transora-core。
//! 本文件负责：Endpoint 生命周期、发现循环、连接接受循环、
//! Tauri 命令与事件（UI 交互）。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    app_lib::run();
}

/// 独立库（便于集成测试与移动端复用入口结构）。
pub mod app_lib {
    use std::collections::HashMap;
    use std::net::SocketAddr;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use serde::Serialize;
    use tauri::{AppHandle, Emitter, Manager};
    use tokio::sync::oneshot;

    use transora_core::connectivity::{self, discovery, pairing, DeviceAllowList};
    use transora_core::error::{Result as CoreResult, TransoraError};
    use transora_core::identity::DeviceIdentity;
    use transora_core::store::{devices, transfers};
    use transora_core::transfer::TransferManifest;

    /// 接收请求确认超时（用户未响应则拒绝；不静默接收未知设备）。
    const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

    /// 应用状态。
    pub struct AppState {
        pub identity: DeviceIdentity,
        pub db_path: PathBuf,
        pub receive_dir: Mutex<PathBuf>,
        pub manager: Arc<connectivity::ConnectionManager>,
        /// 发现映射：device_id → 最近一次广播的直连地址（IP 取自广播源，端口取自载荷）
        pub discovered: Mutex<HashMap<String, SocketAddr>>,
        /// 接收确认等待表：request_id → 决定发送端（0=拒绝 1=覆盖接受 2=重命名接受）
        pub pending_requests: Mutex<HashMap<u32, oneshot::Sender<u8>>>,
        pub next_request_id: AtomicU32,
        /// 活跃发送任务：task_id → 连接句柄（取消用）
        pub active_sends: Mutex<HashMap<String, iroh::endpoint::Connection>>,
        /// 会话内发送文件路径：task_id → paths（重试用）
        pub send_paths: Mutex<HashMap<String, Vec<String>>>,
        /// 发现开关缓存（避免每秒读库）
        pub discovery_enabled: std::sync::atomic::AtomicBool,
        /// 关闭窗口时驻留托盘（06 规范，默认开启，可配置）
        pub close_to_tray: std::sync::atomic::AtomicBool,
        /// 浏览器临时会话（V1.1）：一次性邀请/会话/撤销
        pub browser_sessions: Mutex<connectivity::browser_session::SessionManager>,
        /// 活跃浏览器会话连接（撤销时主动关闭）
        pub browser_conns: Mutex<HashMap<String, iroh::endpoint::Connection>>,
        /// Relay 地址（浏览器邀请链接需要；None = 未配置）
        pub relay_url: Option<String>,
        /// 企业策略（V2.0）：本地缓存 + 控制面拉取；未纳管时强制入口全部放行
        pub policy: Arc<transora_core::policy::PolicyManager>,
        /// 企业审计（V2.0）：纳管状态下的最小元数据事件队列
        pub audit: Arc<transora_core::audit::AuditQueue>,
        /// 设备所属分组（控制面同步；(id, name) 列表）
        pub device_groups: Mutex<Vec<(String, String)>>,
    }

    impl AppState {
        /// 打开数据库连接（每次命令独立连接，避免跨线程共享句柄）。
        pub fn db(&self) -> CoreResult<rusqlite::Connection> {
            transora_core::store::open(&self.db_path)
        }

        /// 数据目录（凭证文件等）。
        fn data_dir(&self) -> PathBuf {
            self.db_path.parent().unwrap_or(&self.db_path).to_path_buf()
        }

        /// 读取企业控制面凭证（base URL + 设备 token）；未配置返回 None。
        /// token 以 DPAPI（Windows）/ 0600（Unix）保护的文件存储，不落其它位置。
        fn control_credentials(&self) -> Option<(String, String)> {
            let db = self.db().ok()?;
            let base = db
                .query_row(
                    "SELECT value FROM settings WHERE key = 'control_url'",
                    [],
                    |r| r.get::<_, String>(0),
                )
                .ok()
                .filter(|s| !s.trim().is_empty())?;
            let stored = std::fs::read(self.data_dir().join("control-token.bin")).ok()?;
            let raw = transora_core::identity::unprotect_key_bytes(&stored).ok()?;
            let token = String::from_utf8(raw).ok()?.trim().to_string();
            if token.is_empty() {
                return None;
            }
            Some((base, token))
        }

        /// 记录一条审计事件并在后台尝试上报（未纳管或未配置控制面 → 不记录）。
        fn record_audit(
            &self,
            peer: &str,
            direction: &str,
            bytes: u64,
            file_count: u32,
            result: &str,
            connection: &str,
        ) {
            if !self.policy.is_managed() {
                return;
            }
            let Some((base, token)) = self.control_credentials() else {
                tracing::debug!("审计事件未上报：缺少控制面凭证");
                return;
            };
            let event = transora_core::audit::AuditEvent::new(
                &self.identity.device_id().to_string(),
                peer,
                direction,
                bytes,
                file_count,
                result,
                connection,
            );
            self.audit.record(event);
            let audit = self.audit.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = audit.flush(&base, &token).await {
                    tracing::debug!(error_kind = "audit", "审计上报暂未成功（保留队列）: {e}");
                }
            });
        }
    }

    #[derive(Debug, Serialize, Clone)]
    pub struct IdentityInfo {
        pub device_id: String,
        pub display_name: String,
        pub fingerprint: String,
        pub protocol_version: u32,
    }

    /// 解析应用数据目录。
    /// 支持 `TRANSORA_DATA_DIR` 环境变量覆盖（便携模式 / 同机多实例测试）。
    fn data_dir(app: &AppHandle) -> Result<PathBuf, String> {
        if let Ok(override_dir) = std::env::var("TRANSORA_DATA_DIR") {
            if !override_dir.trim().is_empty() {
                let p = PathBuf::from(override_dir);
                std::fs::create_dir_all(&p).map_err(|e| format!("无法创建数据目录: {e}"))?;
                return Ok(p);
            }
        }
        let dir = app
            .path()
            .app_data_dir()
            .map_err(|e| format!("无法确定数据目录: {e}"))?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建数据目录: {e}"))?;
        Ok(dir)
    }

    pub fn run() {
        tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| "info".into()),
            )
            .init();

        // single-instance：第二实例启动时聚焦已有窗口（便携/测试模式除外）
        let mut builder = tauri::Builder::default();
        if std::env::var("TRANSORA_DATA_DIR").is_err() {
            builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.show();
                    let _ = w.unminimize();
                    let _ = w.set_focus();
                }
            }));
        }

        builder
            .plugin(tauri_plugin_dialog::init())
            .plugin(tauri_plugin_fs::init())
            .plugin(tauri_plugin_clipboard_manager::init())
            .setup(|app| {
                let handle = app.handle().clone();
                let dir = data_dir(&handle).map_err(std::io::Error::other)?;
                let identity =
                    match DeviceIdentity::load_from_dir(&dir).map_err(std::io::Error::other)? {
                        Some(id) => id,
                        None => {
                            let id = DeviceIdentity::generate(hostname_of());
                            id.save_to_dir(&dir).map_err(std::io::Error::other)?;
                            id
                        }
                    };
                let receive_dir = dir.join("received");
                std::fs::create_dir_all(&receive_dir)?;
                let db_path = dir.join("transora.db");
                let db = transora_core::store::open(&db_path)?;

                // 企业策略（V2.0）：先加载策略缓存，再校验 Relay 配置
                // （未纳管时放行；纳管且违规 → 忽略 Relay 配置，仅局域网）
                let policy = Arc::new(transora_core::policy::PolicyManager::load_or_default(&dir));
                let mut relay_url: Option<String> = db
                    .query_row(
                        "SELECT value FROM settings WHERE key = 'relay_url'",
                        [],
                        |r| r.get::<_, String>(0),
                    )
                    .ok()
                    .filter(|s| !s.is_empty());
                if let Err(e) = policy.enforce_relay(relay_url.as_deref()) {
                    tracing::warn!("企业策略禁用 Relay 配置，本次启动仅局域网: {e}");
                    relay_url = None;
                }
                let manager = tauri::async_runtime::block_on(async {
                    connectivity::ConnectionManager::new(identity.clone(), relay_url.as_deref())
                        .await
                })
                .map_err(|e| std::io::Error::other(e.to_string()))?;
                let manager = Arc::new(manager);
                let allow_list = DeviceAllowList::load_trusted(devices::trusted_ids(&db)?);
                let discovery_enabled = db
                    .query_row(
                        "SELECT value FROM settings WHERE key = 'discovery_enabled'",
                        [],
                        |r| r.get::<_, String>(0),
                    )
                    .ok()
                    .map(|v| v != "false")
                    .unwrap_or(true);
                // 关闭窗口时最小化到托盘（06 规范：默认可配置托盘驻留）
                let close_to_tray = db
                    .query_row(
                        "SELECT value FROM settings WHERE key = 'close_to_tray'",
                        [],
                        |r| r.get::<_, String>(0),
                    )
                    .ok()
                    .map(|v| v != "false")
                    .unwrap_or(true);
                drop(db);
                let _ = allow_list; // 会话准入列表（自动接收策略 V1.0 暂未启用，弹出确认）

                // 托盘：显示主窗口 / 退出（退出行为明确，不隐式杀进程）
                // 托盘创建失败（如 Linux 无 AppIndicator/桌面会话）不应阻止应用启动——
                // 降级为无托盘运行，关闭窗口行为仍按 close_to_tray 设置处理。
                let tray_result: tauri::Result<()> = (|| {
                    use tauri::menu::{Menu, MenuItem};
                    use tauri::tray::TrayIconBuilder;
                    let show = MenuItem::with_id(app, "show", "显示主窗口", true, None::<&str>)?;
                    let quit = MenuItem::with_id(app, "quit", "退出 Transora", true, None::<&str>)?;
                    let menu = Menu::with_items(app, &[&show, &quit])?;
                    let mut tray = TrayIconBuilder::with_id("main-tray")
                        .menu(&menu)
                        .tooltip("Transora — Files Move Freely.")
                        .on_menu_event(|app, event| match event.id.as_ref() {
                            "show" => {
                                if let Some(w) = app.get_webview_window("main") {
                                    let _ = w.show();
                                    let _ = w.unminimize();
                                    let _ = w.set_focus();
                                }
                            }
                            "quit" => app.exit(0),
                            _ => {}
                        });
                    if let Some(icon) = app.default_window_icon() {
                        tray = tray.icon(icon.clone());
                    }
                    tray.build(app)?;
                    Ok(())
                })();
                if let Err(e) = tray_result {
                    tracing::warn!(error_kind = "tray", "系统托盘不可用，降级为无托盘运行: {e}");
                }

                let port = local_quic_port(manager.endpoint());
                let state = Arc::new(AppState {
                    identity: identity.clone(),
                    db_path: db_path.clone(),
                    receive_dir: Mutex::new(receive_dir),
                    manager: manager.clone(),
                    discovered: Mutex::new(HashMap::new()),
                    pending_requests: Mutex::new(HashMap::new()),
                    next_request_id: AtomicU32::new(1),
                    active_sends: Mutex::new(HashMap::new()),
                    send_paths: Mutex::new(HashMap::new()),
                    discovery_enabled: std::sync::atomic::AtomicBool::new(discovery_enabled),
                    close_to_tray: std::sync::atomic::AtomicBool::new(close_to_tray),
                    browser_sessions: Mutex::new(
                        connectivity::browser_session::SessionManager::default(),
                    ),
                    browser_conns: Mutex::new(HashMap::new()),
                    relay_url: relay_url.clone(),
                    policy,
                    audit: Arc::new(transora_core::audit::AuditQueue::new()),
                    device_groups: Mutex::new(Vec::new()),
                });
                app.manage(state.clone());
                // 关闭窗口拦截：托盘驻留时仅隐藏（可在设置中关闭该行为）
                if let Some(win) = app.get_webview_window("main") {
                    let state_for_close = state.clone();
                    let win_hide = win.clone();
                    win.on_window_event(move |event| {
                        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                            if state_for_close
                                .close_to_tray
                                .load(std::sync::atomic::Ordering::Relaxed)
                            {
                                api.prevent_close();
                                let _ = win_hide.hide();
                            }
                        }
                    });
                }

                // 后台：发现循环（广播 + 监听）
                tauri::async_runtime::spawn(discovery_loop(handle.clone(), state.clone(), port));
                // 后台：连接接受循环
                let accept_state = state.clone();
                tauri::async_runtime::spawn(async move {
                    accept_loop(handle, accept_state, manager).await;
                });

                tracing::info!(
                    "Transora 启动完成 endpoint={} relay={:?} 数据目录: {}",
                    identity.device_id(),
                    relay_url,
                    dir.display()
                );
                Ok(())
            })
            .invoke_handler(tauri::generate_handler![
                get_identity,
                get_receive_dir,
                set_receive_dir,
                network_status,
                list_devices,
                start_pairing,
                pair_with,
                send_files,
                respond_request,
                list_transfers,
                cancel_transfer,
                get_retry_paths,
                set_relay_url,
                get_relay_url,
                get_settings,
                set_discovery_enabled,
                set_close_to_tray,
                set_device_alias,
                set_device_favorite,
                clear_history,
                list_groups,
                create_group,
                delete_group,
                add_device_to_group,
                remove_device_from_group,
                export_history,
                set_invite_link_base,
                create_browser_invite,
                list_browser_sessions,
                revoke_browser_session,
                send_to_browser,
                get_policy,
                fetch_device_groups,
                refresh_policy,
            ])
            .run(tauri::generate_context!())
            .expect("Transora 启动失败");
    }

    /// 最小 URL 编码（query 值用）。
    fn urlencode(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for b in s.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    out.push(b as char)
                }
                _ => out.push_str(&format!("%{b:02X}")),
            }
        }
        out
    }

    /// 写保护凭证文件：Unix 以 0600 创建；Windows 内容已由 DPAPI 保护。
    fn write_secret_file(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(path)?;
            f.write_all(bytes)
        }
        #[cfg(not(unix))]
        {
            std::fs::write(path, bytes)
        }
    }

    fn hostname_of() -> String {
        std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "Transora 设备".into())
    }

    /// 取 Endpoint 本地 QUIC 端口（用于发现广播）。
    fn local_quic_port(endpoint: &iroh::Endpoint) -> u16 {
        endpoint
            .addr()
            .ip_addrs()
            .next()
            .and_then(|a| match a {
                std::net::SocketAddr::V4(v4) => Some(v4.port()),
                _ => None,
            })
            .unwrap_or(0)
    }

    /// 发现循环：周期广播自身 + 轮询收到的广播。
    /// settings 中 `discovery_enabled=false` 时暂停（每轮重新检查）。
    async fn discovery_loop(handle: AppHandle, state: Arc<AppState>, quic_port: u16) {
        let bsock = match discovery::open_broadcast_socket() {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("发现广播套接字失败: {e}");
                return;
            }
        };
        let lsock = match discovery::open_listen_socket() {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("发现监听套接字失败（端口可能被占用）: {e}");
                return;
            }
        };
        loop {
            // 发现开关：关闭时跳过广播与接收（每轮重新检查）
            if !state
                .discovery_enabled
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
            // 广播自身
            if let Ok(packet) =
                discovery::build_announce(&state.identity, pairing::current_platform(), quic_port)
            {
                let _ = discovery::send_broadcast(&bsock, &packet);
            }
            // 收广播（1 秒窗口）
            let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
            while tokio::time::Instant::now() < deadline {
                let lsock2 = match lsock.try_clone() {
                    Ok(s) => s,
                    Err(_) => break,
                };
                let poll = tokio::task::spawn_blocking(move || {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis() as u64)
                        .unwrap_or(0);
                    discovery::poll_announce(&lsock2, now)
                })
                .await;
                match poll {
                    Ok(Ok(Some(device))) => {
                        let id = device.payload.device_id.clone();
                        // 忽略自身广播
                        if id == state.identity.device_id().to_string() {
                            continue;
                        }
                        // 直连地址：广播源 IP + 载荷端口
                        let addr = SocketAddr::new(device.source_ip, device.payload.quic_port);
                        state.discovered.lock().unwrap().insert(id.clone(), addr);
                        // 入库（upsert，不自动信任）
                        if let Ok(db) = state.db() {
                            let _ = devices::upsert(
                                &db,
                                &id,
                                &device.payload.display_name,
                                &device.payload.platform,
                            );
                        }
                        let _ = handle.emit(
                            "device-discovered",
                            serde_json::json!({
                                "device_id": id,
                                "display_name": device.payload.display_name,
                                "platform": device.payload.platform,
                            }),
                        );
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(e)) => tracing::debug!("发现轮询错误: {e}"),
                    Err(e) => tracing::debug!("发现任务错误: {e}"),
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }

    /// 连接接受循环：按 ALPN 分发 pairing / transfer。
    async fn accept_loop(
        handle: AppHandle,
        state: Arc<AppState>,
        manager: Arc<connectivity::ConnectionManager>,
    ) {
        let endpoint = manager.endpoint().clone();
        loop {
            let Some(incoming) = endpoint.accept().await else {
                break;
            };
            let accepting = match incoming.accept() {
                Ok(a) => a,
                Err(e) => {
                    tracing::debug!("入站连接握手失败: {e}");
                    continue;
                }
            };
            let state2 = state.clone();
            let manager2 = manager.clone();
            let handle2 = handle.clone();
            tauri::async_runtime::spawn(async move {
                let Ok(conn) = accepting.await else {
                    return;
                };
                let alpn = conn.alpn().to_vec();
                if alpn == pairing::PAIRING_ALPN {
                    handle_pairing_conn(handle2, state2, manager2, conn).await;
                } else if alpn == transora_core::TRANSFER_ALPN {
                    handle_transfer_conn(handle2, state2, conn).await;
                } else if alpn == transora_core::TRANSFER_V2_ALPN {
                    handle_transfer_conn_v2(handle2, state2, conn).await;
                } else if alpn == connectivity::browser_session::BROWSER_SESSION_ALPN {
                    handle_browser_session(handle2, state2, conn).await;
                } else {
                    tracing::debug!(alpn = ?alpn, "未知 ALPN，拒绝");
                }
            });
        }
    }

    /// 配对请求处理（accept 侧）：验证码 → 响应 → 互信入库。
    async fn handle_pairing_conn(
        handle: AppHandle,
        state: Arc<AppState>,
        manager: Arc<connectivity::ConnectionManager>,
        conn: iroh::endpoint::Connection,
    ) {
        let remote = conn.remote_id().to_string();
        let Ok((mut send, mut recv)) = conn.accept_bi().await else {
            return;
        };
        let Ok(req) = read_json::<pairing::PairRequest>(&mut recv).await else {
            return;
        };
        let resp = manager.handle_pairing_request(&req);
        let accepted = resp.accepted;
        let _ = write_json(&mut send, &resp).await;
        if accepted {
            manager.finish_pairing();
            // 对方入库并置为可信
            if let Ok(db) = state.db() {
                let _ = devices::upsert(&db, &remote, &req.display_name, &req.platform);
                let _ = devices::set_trusted(&db, &remote, true);
            }
            let _ = handle.emit(
                "device-paired",
                serde_json::json!({
                    "device_id": remote,
                    "display_name": req.display_name,
                }),
            );
        }
    }

    /// 浏览器临时会话（accept 侧，V1.1）：
    /// 一次性邀请验证 → 会话内多轮传输（每轮都经 UI 确认，浏览器不静默接收）。
    async fn handle_browser_session(
        handle: AppHandle,
        state: Arc<AppState>,
        conn: iroh::endpoint::Connection,
    ) {
        use transora_core::connectivity::browser_session::SessionEvent;
        let desktop_name = state.identity.display_name().to_string();
        let receive_dir = state.receive_dir.lock().unwrap().clone();

        // 每轮传输都走 UI 确认（与桌面设备一致）
        let handle_for_decide = handle.clone();
        let state_for_decide = state.clone();
        let decide = move |ctx: transora_core::connectivity::transfer::IncomingContext| {
            let handle = handle_for_decide.clone();
            let state = state_for_decide.clone();
            Box::pin(async move {
                let (id, rx) = {
                    let (tx, rx) = oneshot::channel();
                    let id = state.next_request_id.fetch_add(1, Ordering::SeqCst);
                    state.pending_requests.lock().unwrap().insert(id, tx);
                    (id, rx)
                };
                let total: u64 = ctx.manifest.files.iter().map(|f| f.size).sum();
                let resumed_bytes: u64 = ctx.resume.iter().map(|r| r.offset).sum();
                // 企业策略（V2.0）：浏览器访客按外部设备对待（未纳管时放行）
                if state.policy.enforce_external_device(false).is_err() {
                    tracing::info!(id, "企业策略拒绝：浏览器访客传输");
                    return AcceptPolicy::Reject;
                }
                let _ = handle.emit(
                    "incoming-request",
                    serde_json::json!({
                        "request_id": id,
                        "remote_device_id": "browser",
                        "task_id": ctx.manifest.task_id,
                        "files": ctx.manifest.files.iter().map(|f| serde_json::json!({
                            "name": f.name, "size": f.size,
                        })).collect::<Vec<_>>(),
                        "total_bytes": total,
                        "resumed_bytes": resumed_bytes,
                        "conflicts": ctx.conflicts,
                    }),
                );
                let decision = tokio::time::timeout(REQUEST_TIMEOUT, rx).await;
                state.pending_requests.lock().unwrap().remove(&id);
                use transora_core::connectivity::transfer::AcceptPolicy;
                match decision {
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

        let state_for_events = state.clone();
        let handle_for_events = handle.clone();
        let conn_for_events = conn.clone();
        let result = connectivity::browser_session::serve_browser_session(
            &conn,
            &state.browser_sessions,
            &desktop_name,
            &receive_dir,
            &decide,
            move |event| match event {
                SessionEvent::Joined {
                    session_id,
                    browser,
                } => {
                    state_for_events
                        .browser_conns
                        .lock()
                        .unwrap()
                        .insert(session_id.clone(), conn_for_events.clone());
                    let _ = handle_for_events.emit(
                        "browser-session-joined",
                        serde_json::json!({ "session_id": session_id, "browser": browser }),
                    );
                }
                SessionEvent::TransferDone { task_id, ok, files } => {
                    // 接收历史入库（浏览器会话连接类型固定为 relay）
                    if !task_id.is_empty() {
                        if let Ok(db) = state_for_events.db() {
                            let records: Vec<transfers::FileRecord> = files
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
                                &task_id,
                                "recv",
                                "browser",
                                "浏览器会话",
                                &records,
                            );
                            let _ = transfers::finish_task(&db, &task_id, ok, None, "relay");
                        }
                        // 企业审计：浏览器会话接收（未纳管时不记录）
                        state_for_events.record_audit(
                            "browser",
                            "recv",
                            files.iter().map(|f| f.size).sum(),
                            files.len() as u32,
                            if ok { "ok" } else { "failed" },
                            "relay",
                        );
                    }
                    let _ = handle_for_events.emit(
                        "transfer-done",
                        serde_json::json!({
                            "task_id": task_id,
                            "direction": "recv",
                            "ok": ok,
                        }),
                    );
                }
                SessionEvent::Left { session_id, reason } => {
                    state_for_events
                        .browser_conns
                        .lock()
                        .unwrap()
                        .remove(&session_id);
                    let _ = handle_for_events.emit(
                        "browser-session-left",
                        serde_json::json!({ "session_id": session_id, "reason": reason }),
                    );
                }
            },
        )
        .await;
        if let Err(e) = result {
            tracing::info!(error_kind = %e.kind(), "浏览器会话结束");
        }
    }

    /// 传输请求（accept 侧）：manifest → UI 确认 → 接收落盘 → 结果入库。
    async fn handle_transfer_conn(
        handle: AppHandle,
        state: Arc<AppState>,
        conn: iroh::endpoint::Connection,
    ) {
        let remote = conn.remote_id().to_string();
        let receive_dir = state.receive_dir.lock().unwrap().clone();
        let (request_id, rx) = {
            let (tx, rx) = oneshot::channel();
            let id = state.next_request_id.fetch_add(1, Ordering::SeqCst);
            state.pending_requests.lock().unwrap().insert(id, tx);
            (id, rx)
        };
        // manifest 捕获（入库用）
        let captured = Arc::new(Mutex::new(None::<Arc<TransferManifest>>));
        let captured2 = captured.clone();
        let handle_for_decide = handle.clone();
        let state_for_decide = state.clone();
        let remote_for_decide = remote.clone();
        let decide = move |ctx: transora_core::connectivity::transfer::IncomingContext| {
            let captured = captured2.clone();
            let handle = handle_for_decide.clone();
            let state = state_for_decide.clone();
            let remote = remote_for_decide.clone();
            Box::pin(async move {
                let manifest = ctx.manifest.clone();
                *captured.lock().unwrap() = Some(manifest.clone());
                // 企业策略（V2.0）：未信任设备不得发起接收（未纳管时放行）
                {
                    let trusted = state
                        .db()
                        .ok()
                        .and_then(|db| devices::trusted_ids(&db).ok())
                        .map(|ids| ids.contains(&remote))
                        .unwrap_or(false);
                    if state.policy.enforce_external_device(trusted).is_err() {
                        tracing::info!(request_id, "企业策略拒绝：外部设备传输");
                        return AcceptPolicy::Reject;
                    }
                }
                let total: u64 = manifest.files.iter().map(|f| f.size).sum();
                let resumed_bytes: u64 = ctx.resume.iter().map(|r| r.offset).sum();
                tracing::info!(request_id, remote = %remote, task = %manifest.task_id, "收到传输请求，等待用户决定");
                let _ = handle.emit(
                    "incoming-request",
                    serde_json::json!({
                        "request_id": request_id,
                        "remote_device_id": remote,
                        "task_id": manifest.task_id,
                        "files": manifest.files.iter().map(|f| serde_json::json!({
                            "name": f.name, "size": f.size,
                        })).collect::<Vec<_>>(),
                        "total_bytes": total,
                        "resumed_bytes": resumed_bytes,
                        "conflicts": ctx.conflicts,
                    }),
                );
                // 等待用户决定（60 秒超时默认拒绝；1=覆盖接受 2=重命名接受 其余=拒绝）
                let decision = tokio::time::timeout(REQUEST_TIMEOUT, rx).await;
                tracing::info!(request_id, ?decision, "接收请求决策结果");
                use transora_core::connectivity::transfer::AcceptPolicy;
                match decision {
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

        let result = connectivity::transfer::run_recv(&conn, &receive_dir, decide).await;
        state.pending_requests.lock().unwrap().remove(&request_id);
        match result {
            Ok((outcome, _received)) => {
                // 入库（接收历史；文件信息来自 manifest）
                let manifest_files = captured
                    .lock()
                    .unwrap()
                    .as_ref()
                    .map(|m| m.files.clone())
                    .unwrap_or_default();
                if let Ok(db) = state.db() {
                    let records: Vec<transfers::FileRecord> = manifest_files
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
                    let _ = transfers::finish_task(&db, &outcome.task_id, true, None, "lan_direct");
                }
                // 企业审计：接收完成（未纳管时不记录）
                state.record_audit(
                    &remote,
                    "recv",
                    manifest_files.iter().map(|f| f.size).sum(),
                    manifest_files.len() as u32,
                    if outcome.verified { "ok" } else { "failed" },
                    "direct",
                );
                let _ = handle.emit(
                    "transfer-done",
                    serde_json::json!({
                        "task_id": outcome.task_id,
                        "direction": "recv",
                        "ok": true,
                    }),
                );
            }
            Err(e) => {
                tracing::info!(remote = %remote, error_kind = %e.kind(), "传输失败或被拒绝");
                // 有 manifest 时也要记录失败历史
                if let Some(m) = captured.lock().unwrap().as_ref() {
                    if let Ok(db) = state.db() {
                        let records: Vec<transfers::FileRecord> = m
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
                            &m.task_id,
                            "recv",
                            &remote,
                            "远端设备",
                            &records,
                        );
                        let kind = connectivity::transfer::connection_kind(&conn);
                        let _ = transfers::finish_task(&db, &m.task_id, false, Some(&e), &kind);
                    }
                }
            }
        }
    }

    async fn read_json<T: serde::de::DeserializeOwned>(
        recv: &mut iroh::endpoint::RecvStream,
    ) -> CoreResult<T> {
        let mut len_buf = [0u8; 4];
        recv.read_exact(&mut len_buf)
            .await
            .map_err(|e| TransoraError::Connection(format!("{e}")))?;
        let len = u32::from_be_bytes(len_buf) as usize;
        if len > 1 << 20 {
            return Err(TransoraError::Protocol("消息超长".into()));
        }
        let mut buf = vec![0u8; len];
        recv.read_exact(&mut buf)
            .await
            .map_err(|e| TransoraError::Connection(format!("{e}")))?;
        serde_json::from_slice(&buf)
            .map_err(|e| TransoraError::Protocol(format!("消息解析失败: {e}")))
    }

    async fn write_json<T: serde::Serialize>(
        send: &mut iroh::endpoint::SendStream,
        value: &T,
    ) -> CoreResult<()> {
        let body = serde_json::to_vec(value).map_err(|e| TransoraError::Protocol(e.to_string()))?;
        send.write_all(&(body.len() as u32).to_be_bytes())
            .await
            .map_err(|e| TransoraError::Connection(format!("{e}")))?;
        send.write_all(&body)
            .await
            .map_err(|e| TransoraError::Connection(format!("{e}")))?;
        Ok(())
    }

    /// 传输请求（accept 侧，协议 v2 多流）：语义与 v1 一致，文件流并发接收。
    async fn handle_transfer_conn_v2(
        handle: AppHandle,
        state: Arc<AppState>,
        conn: iroh::endpoint::Connection,
    ) {
        let remote = conn.remote_id().to_string();
        let receive_dir = state.receive_dir.lock().unwrap().clone();
        let (request_id, rx) = {
            let (tx, rx) = oneshot::channel();
            let id = state.next_request_id.fetch_add(1, Ordering::SeqCst);
            state.pending_requests.lock().unwrap().insert(id, tx);
            (id, rx)
        };
        // manifest 捕获（入库用）
        let captured = Arc::new(Mutex::new(None::<Arc<TransferManifest>>));
        let captured2 = captured.clone();
        let handle_for_decide = handle.clone();
        let state_for_decide = state.clone();
        let remote_for_decide = remote.clone();
        let decide = move |ctx: transora_core::connectivity::transfer::IncomingContext| {
            let captured = captured2.clone();
            let handle = handle_for_decide.clone();
            let state = state_for_decide.clone();
            let remote = remote_for_decide.clone();
            Box::pin(async move {
                let manifest = ctx.manifest.clone();
                *captured.lock().unwrap() = Some(manifest.clone());
                // 企业策略（V2.0）：未信任设备不得发起接收（未纳管时放行）
                {
                    let trusted = state
                        .db()
                        .ok()
                        .and_then(|db| devices::trusted_ids(&db).ok())
                        .map(|ids| ids.contains(&remote))
                        .unwrap_or(false);
                    if state.policy.enforce_external_device(trusted).is_err() {
                        tracing::info!(request_id, "企业策略拒绝：外部设备传输");
                        return AcceptPolicy::Reject;
                    }
                }
                let total: u64 = manifest.files.iter().map(|f| f.size).sum();
                let resumed_bytes: u64 = ctx.resume.iter().map(|r| r.offset).sum();
                tracing::info!(request_id, remote = %remote, task = %manifest.task_id, "收到传输请求，等待用户决定");
                let _ = handle.emit(
                    "incoming-request",
                    serde_json::json!({
                        "request_id": request_id,
                        "remote_device_id": remote,
                        "task_id": manifest.task_id,
                        "files": manifest.files.iter().map(|f| serde_json::json!({
                            "name": f.name, "size": f.size,
                        })).collect::<Vec<_>>(),
                        "total_bytes": total,
                        "resumed_bytes": resumed_bytes,
                        "conflicts": ctx.conflicts,
                    }),
                );
                // 等待用户决定（60 秒超时默认拒绝；1=覆盖接受 2=重命名接受 其余=拒绝）
                let decision = tokio::time::timeout(REQUEST_TIMEOUT, rx).await;
                tracing::info!(request_id, ?decision, "接收请求决策结果");
                use transora_core::connectivity::transfer::AcceptPolicy;
                match decision {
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

        let result = connectivity::transfer::run_recv_v2(&conn, &receive_dir, decide).await;
        state.pending_requests.lock().unwrap().remove(&request_id);
        match result {
            Ok((outcome, _received)) => {
                // 入库（接收历史；文件信息来自 manifest）
                let manifest_files = captured
                    .lock()
                    .unwrap()
                    .as_ref()
                    .map(|m| m.files.clone())
                    .unwrap_or_default();
                if let Ok(db) = state.db() {
                    let records: Vec<transfers::FileRecord> = manifest_files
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
                    let _ = transfers::finish_task(&db, &outcome.task_id, true, None, "lan_direct");
                }
                // 企业审计：接收完成（未纳管时不记录）
                state.record_audit(
                    &remote,
                    "recv",
                    manifest_files.iter().map(|f| f.size).sum(),
                    manifest_files.len() as u32,
                    if outcome.verified { "ok" } else { "failed" },
                    "direct",
                );
                let _ = handle.emit(
                    "transfer-done",
                    serde_json::json!({
                        "task_id": outcome.task_id,
                        "direction": "recv",
                        "ok": true,
                    }),
                );
            }
            Err(e) => {
                tracing::info!(remote = %remote, error_kind = %e.kind(), "传输失败或被拒绝");
                // 有 manifest 时也要记录失败历史
                if let Some(m) = captured.lock().unwrap().as_ref() {
                    if let Ok(db) = state.db() {
                        let records: Vec<transfers::FileRecord> = m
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
                            &m.task_id,
                            "recv",
                            &remote,
                            "远端设备",
                            &records,
                        );
                        let kind = connectivity::transfer::connection_kind(&conn);
                        let _ = transfers::finish_task(&db, &m.task_id, false, Some(&e), &kind);
                    }
                }
            }
        }
    }

    // ===================== Tauri 命令 =====================

    /// 设备身份信息。
    #[tauri::command]
    fn get_identity(state: tauri::State<'_, Arc<AppState>>) -> IdentityInfo {
        let s = state.inner();
        IdentityInfo {
            device_id: s.identity.device_id().to_string(),
            display_name: s.identity.display_name().to_string(),
            fingerprint: s.identity.fingerprint(),
            protocol_version: transora_core::PROTOCOL_VERSION,
        }
    }

    /// 接收目录。
    #[tauri::command]
    fn get_receive_dir(state: tauri::State<'_, Arc<AppState>>) -> String {
        state
            .inner()
            .receive_dir
            .lock()
            .unwrap()
            .display()
            .to_string()
    }

    /// 修改接收目录。
    #[tauri::command]
    fn set_receive_dir(state: tauri::State<'_, Arc<AppState>>, path: String) -> Result<(), String> {
        let p = PathBuf::from(&path);
        std::fs::create_dir_all(&p).map_err(|e| e.to_string())?;
        *state.inner().receive_dir.lock().unwrap() = p;
        Ok(())
    }

    /// 网络状态（UI 顶部展示）。
    #[tauri::command]
    fn network_status(state: tauri::State<'_, Arc<AppState>>) -> serde_json::Value {
        let s = state.inner();
        let ep = s.manager.endpoint();
        serde_json::json!({
            "endpoint_id": s.identity.device_id().to_string(),
            "direct_addrs": ep.addr().ip_addrs().map(|a| a.to_string()).collect::<Vec<_>>(),
            "relay_urls": ep.addr().relay_urls().map(|u| u.to_string()).collect::<Vec<_>>(),
        })
    }

    /// 已知设备列表。
    #[tauri::command]
    fn list_devices(
        state: tauri::State<'_, Arc<AppState>>,
    ) -> Result<Vec<serde_json::Value>, String> {
        let db = state.inner().db().map_err(|e| e.to_string())?;
        devices::list(&db)
            .map(|v| {
                v.into_iter()
                    .map(|d| {
                        serde_json::json!({
                            "device_id": d.device_id,
                            "display_name": d.display_name,
                            "platform": d.platform,
                            "trusted": d.trusted,
                            "last_seen_at": d.last_seen_at,
                            "alias": d.alias,
                            "favorite": d.favorite,
                        })
                    })
                    .collect()
            })
            .map_err(|e| e.to_string())
    }

    /// 发起配对：生成展示码。
    #[tauri::command]
    fn start_pairing(state: tauri::State<'_, Arc<AppState>>) -> serde_json::Value {
        let code = state.inner().manager.start_pairing();
        serde_json::json!({ "code": code.as_str() })
    }

    /// 作为请求方发起配对：连接对端，提交看到的码。
    #[tauri::command]
    async fn pair_with(
        state: tauri::State<'_, Arc<AppState>>,
        device_id: String,
        code: String,
    ) -> Result<serde_json::Value, String> {
        let s = state.inner().clone();
        let remote: iroh::EndpointId = device_id
            .parse()
            .map_err(|_| format!("设备 ID 非法: {device_id}"))?;
        let addr_ip = s.discovered.lock().unwrap().get(&device_id).copied();
        let mut addrs = Vec::new();
        if let Some(sa) = addr_ip {
            addrs.push(iroh::TransportAddr::Ip(sa));
        }
        let addr = iroh::EndpointAddr::from_parts(remote, addrs);
        let conn = s
            .manager
            .endpoint()
            .connect(addr, pairing::PAIRING_ALPN)
            .await
            .map_err(|e| format!("连接失败: {e}"))?;
        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|e| format!("打开流失败: {e}"))?;
        let req = pairing::PairRequest {
            code,
            display_name: s.identity.display_name().to_string(),
            platform: pairing::current_platform().to_string(),
        };
        write_json(&mut send, &req)
            .await
            .map_err(|e| e.to_string())?;
        let resp: pairing::PairResponse = read_json(&mut recv).await.map_err(|e| e.to_string())?;
        if resp.accepted {
            let db = s.db().map_err(|e| e.to_string())?;
            devices::upsert(&db, &device_id, &resp.display_name, &resp.platform)
                .map_err(|e| e.to_string())?;
            devices::set_trusted(&db, &device_id, true).map_err(|e| e.to_string())?;
        }
        Ok(serde_json::json!({
            "accepted": resp.accepted,
            "reason": resp.reason,
            "display_name": resp.display_name,
        }))
    }

    /// 发送文件到浏览器会话（桌面端为发送方；浏览器端接收并保存）。
    #[tauri::command]
    async fn send_to_browser(
        app: tauri::AppHandle,
        state: tauri::State<'_, Arc<AppState>>,
        session_id: String,
        paths: Vec<String>,
        task_id: Option<String>,
    ) -> Result<serde_json::Value, String> {
        let s = state.inner().clone();
        let conn = {
            let conns = s.browser_conns.lock().unwrap();
            conns
                .get(&session_id)
                .cloned()
                .ok_or_else(|| "浏览器会话不存在或已断开".to_string())?
        };
        let task_id = task_id.unwrap_or_else(|| {
            format!(
                "t-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0)
            )
        });
        let input: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
        let files: Vec<(PathBuf, String)> =
            transora_core::transfer::expand_send_paths(&input).map_err(|e| e.to_string())?;

        // 企业策略（V2.0）：文件数/大小上限；浏览器邀请访客按外部设备对待
        {
            let max_file_bytes = files
                .iter()
                .filter_map(|(p, _)| std::fs::metadata(p).ok().map(|m| m.len()))
                .max()
                .unwrap_or(0);
            s.policy
                .enforce_transfer(files.len(), max_file_bytes)
                .map_err(|e| e.to_string())?;
            s.policy
                .enforce_external_device(false)
                .map_err(|e| e.to_string())?;
        }

        // 预建历史（发送方向；SHA-256 会话内完成）
        {
            let db = s.db().map_err(|e| e.to_string())?;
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
            let _ =
                transfers::record_task(&db, &task_id, "send", "browser", "浏览器会话", &records);
        }

        let handle_for_progress = app.clone();
        let s2 = s.clone();
        let task_id2 = task_id.clone();
        // 审计用规模（files 随后被 move 进发送函数）
        let audit_count = files.len() as u32;
        let audit_bytes: u64 = files
            .iter()
            .map(|(p, _)| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
            .sum();
        // 浏览器端 wasm 为 v1 协议（协议文档 §10/§11）
        let result = connectivity::transfer::run_send(&conn, &task_id2, files, move |p| {
            let _ = handle_for_progress.emit(
                "transfer-progress",
                serde_json::json!({
                    "task_id": p.task_id,
                    "file_index": p.file_index,
                    "file_name": p.file_name,
                    "total_files": p.total_files,
                    "total_bytes": p.total_bytes,
                    "done_bytes": p.done_bytes,
                    "resumed": p.resumed,
                }),
            );
        })
        .await;

        match result {
            Ok(outcome) => {
                let db = s2.db().map_err(|e| e.to_string())?;
                let _ =
                    transfers::finish_task(&db, &outcome.task_id, outcome.verified, None, "relay");
                // 企业审计：浏览器会话（未纳管时不记录）
                s2.record_audit(
                    "browser",
                    "send",
                    audit_bytes,
                    audit_count,
                    if outcome.verified { "ok" } else { "failed" },
                    &outcome.connection,
                );
                let _ = app.emit(
                    "transfer-done",
                    serde_json::json!({
                        "task_id": outcome.task_id,
                        "direction": "send",
                        "ok": outcome.verified,
                    }),
                );
                Ok(serde_json::json!({ "verified": outcome.verified }))
            }
            Err(e) => {
                let db = s2.db().map_err(|e2| e2.to_string())?;
                let _ = transfers::finish_task(&db, &task_id, false, Some(&e), "relay");
                s2.record_audit(
                    "browser",
                    "send",
                    audit_bytes,
                    audit_count,
                    "failed",
                    "relay",
                );
                let _ = app.emit(
                    "transfer-done",
                    serde_json::json!({
                        "task_id": task_id,
                        "direction": "send",
                        "ok": false,
                        "error": e.to_string(),
                    }),
                );
                Err(e.to_string())
            }
        }
    }

    /// 发送文件到指定设备。`task_id` 提供时重试原任务（触发接收端续传）。
    #[tauri::command]
    async fn send_files(
        app: tauri::AppHandle,
        state: tauri::State<'_, Arc<AppState>>,
        device_id: String,
        paths: Vec<String>,
        task_id: Option<String>,
    ) -> Result<serde_json::Value, String> {
        let s = state.inner().clone();
        // 目标为浏览器会话：复用已建立的会话连接（桌面端为发送方）
        if let Some(session_id) = device_id.strip_prefix("browser:") {
            return send_to_browser(app, state, session_id.to_string(), paths, task_id).await;
        }
        let remote: iroh::EndpointId = device_id
            .parse()
            .map_err(|_| format!("设备 ID 非法: {device_id}"))?;
        let addr_ip = s.discovered.lock().unwrap().get(&device_id).copied();
        let mut addrs = Vec::new();
        if let Some(sa) = addr_ip {
            addrs.push(iroh::TransportAddr::Ip(sa));
        }
        let addr = iroh::EndpointAddr::from_parts(remote, addrs);
        let task_id = task_id.unwrap_or_else(|| {
            format!(
                "t-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0)
            )
        });
        // 文件或文件夹：文件夹递归展开（保留目录结构，跳过符号链接）
        let input: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
        let files: Vec<(PathBuf, String)> =
            transora_core::transfer::expand_send_paths(&input).map_err(|e| e.to_string())?;

        // 企业策略（V2.0）：任务文件数/单文件大小上限 + 目标设备信任（未纳管时放行）
        {
            let max_file_bytes = files
                .iter()
                .filter_map(|(p, _)| std::fs::metadata(p).ok().map(|m| m.len()))
                .max()
                .unwrap_or(0);
            s.policy
                .enforce_transfer(files.len(), max_file_bytes)
                .map_err(|e| e.to_string())?;
            let trusted = s
                .db()
                .ok()
                .and_then(|db| transora_core::store::devices::trusted_ids(&db).ok())
                .map(|ids| ids.contains(&device_id))
                .unwrap_or(false);
            s.policy
                .enforce_external_device(trusted)
                .map_err(|e| e.to_string())?;
        }

        // 预建历史记录（发送前；SHA-256 在会话内完成）
        {
            let db = s.db().map_err(|e| e.to_string())?;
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

        let handle = app.clone();
        let handle_for_progress = handle.clone();
        let s2 = s.clone();
        let task_id2 = task_id.clone();
        // 优先 v2，对端不支持时自动回退 v1（协议兼容）
        let (conn, version) = connectivity::connect_transfer(s.manager.endpoint(), addr)
            .await
            .map_err(|e| format!("连接失败: {e}"))?;
        tracing::info!(protocol = version.as_str(), "传输连接已建立");
        // 登记活跃任务（供取消），结束后移除
        s.active_sends
            .lock()
            .unwrap()
            .insert(task_id.clone(), conn.clone());
        s.send_paths
            .lock()
            .unwrap()
            .insert(task_id.clone(), paths.clone());
        // 审计用规模（files 随后被 move 进发送函数）
        let audit_count = files.len() as u32;
        let audit_bytes: u64 = files
            .iter()
            .map(|(p, _)| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
            .sum();
        let state_for_cleanup = s.clone();
        let result = match version {
            connectivity::TransferVersion::V2 => {
                connectivity::transfer::run_send_v2(&conn, &task_id2, files, move |p| {
                    let _ = handle_for_progress.emit(
                        "transfer-progress",
                        serde_json::json!({
                            "task_id": p.task_id,
                            "file_index": p.file_index,
                            "file_name": p.file_name,
                            "total_files": p.total_files,
                            "total_bytes": p.total_bytes,
                            "done_bytes": p.done_bytes,
                            "resumed": p.resumed,
                        }),
                    );
                })
                .await
            }
            connectivity::TransferVersion::V1 => {
                connectivity::transfer::run_send(&conn, &task_id2, files, move |p| {
                    let _ = handle_for_progress.emit(
                        "transfer-progress",
                        serde_json::json!({
                            "task_id": p.task_id,
                            "file_index": p.file_index,
                            "file_name": p.file_name,
                            "total_files": p.total_files,
                            "total_bytes": p.total_bytes,
                            "done_bytes": p.done_bytes,
                            "resumed": p.resumed,
                        }),
                    );
                })
                .await
            }
        };
        state_for_cleanup
            .active_sends
            .lock()
            .unwrap()
            .remove(&task_id);

        match result {
            Ok(outcome) => {
                let db = s2.db().map_err(|e| e.to_string())?;
                let _ = transfers::finish_task(
                    &db,
                    &outcome.task_id,
                    outcome.verified,
                    None,
                    &outcome.connection,
                );
                // 企业审计：发送完成（未纳管时不记录）
                s2.record_audit(
                    &device_id,
                    "send",
                    audit_bytes,
                    audit_count,
                    if outcome.verified { "ok" } else { "failed" },
                    &outcome.connection,
                );
                let _ = handle.emit(
                    "transfer-done",
                    serde_json::json!({
                        "task_id": outcome.task_id,
                        "direction": "send",
                        "ok": outcome.verified,
                    }),
                );
                Ok(serde_json::json!({ "verified": outcome.verified }))
            }
            Err(e) => {
                let db = s2.db().map_err(|e2| e2.to_string())?;
                let kind = connectivity::transfer::connection_kind(&conn);
                let _ = transfers::finish_task(&db, &task_id, false, Some(&e), &kind);
                s2.record_audit(
                    &device_id,
                    "send",
                    audit_bytes,
                    audit_count,
                    "failed",
                    &kind,
                );
                let _ = handle.emit(
                    "transfer-done",
                    serde_json::json!({
                        "task_id": task_id,
                        "direction": "send",
                        "ok": false,
                        "error": e.to_string(),
                    }),
                );
                Err(e.to_string())
            }
        }
    }

    /// 用户对接收请求的响应。`decision`: 0=拒绝 1=覆盖接受 2=重命名接受。
    #[tauri::command]
    fn respond_request(
        state: tauri::State<'_, Arc<AppState>>,
        request_id: u32,
        decision: u8,
    ) -> Result<(), String> {
        if let Some(tx) = state
            .inner()
            .pending_requests
            .lock()
            .unwrap()
            .remove(&request_id)
        {
            let _ = tx.send(decision);
            Ok(())
        } else {
            Err("请求不存在或已超时".into())
        }
    }

    /// 取消发送任务（关闭连接；接收端保留 `.part`，重试可续传）。
    #[tauri::command]
    fn cancel_transfer(
        state: tauri::State<'_, Arc<AppState>>,
        task_id: String,
    ) -> Result<(), String> {
        let conn = state.inner().active_sends.lock().unwrap().remove(&task_id);
        match conn {
            Some(conn) => {
                conn.close(0u32.into(), b"cancelled");
                Ok(())
            }
            None => Err("任务不存在或已结束".into()),
        }
    }

    /// 会话内重试：取回原任务的文件路径（供 UI 直接重发）。
    #[tauri::command]
    fn get_retry_paths(
        state: tauri::State<'_, Arc<AppState>>,
        task_id: String,
    ) -> Result<Vec<String>, String> {
        let s = state.inner();
        // 跨会话：从数据库读源路径；回退内存（旧任务）
        if let Ok(db) = s.db() {
            if let Ok(paths) = transfers::retry_paths(&db, &task_id) {
                if !paths.is_empty() {
                    return Ok(paths);
                }
            }
        }
        s.send_paths
            .lock()
            .unwrap()
            .get(&task_id)
            .cloned()
            .ok_or_else(|| "没有可用的重试路径（文件可能已被移动）".into())
    }

    /// 修改 Relay 地址（写入 settings；重启生效）。空字符串 = 禁用 Relay（仅局域网）。
    #[tauri::command]
    fn set_relay_url(state: tauri::State<'_, Arc<AppState>>, url: String) -> Result<(), String> {
        // 企业策略（V2.0）：Relay 白名单（未纳管时放行）
        state
            .inner()
            .policy
            .enforce_relay(if url.trim().is_empty() {
                None
            } else {
                Some(url.trim())
            })
            .map_err(|e| e.to_string())?;
        let db = state.inner().db().map_err(|e| e.to_string())?;
        db.execute(
            "INSERT INTO settings (key, value) VALUES ('relay_url', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![url.trim()],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 当前 Relay 配置。
    #[tauri::command]
    fn get_relay_url(state: tauri::State<'_, Arc<AppState>>) -> Result<String, String> {
        let db = state.inner().db().map_err(|e| e.to_string())?;
        db.query_row(
            "SELECT value FROM settings WHERE key = 'relay_url'",
            [],
            |r| r.get::<_, String>(0),
        )
        .map_err(|_| String::new())
    }

    /// 当前生效的企业策略（只读展示；无旁路开关）。
    #[tauri::command]
    fn get_policy(state: tauri::State<'_, Arc<AppState>>) -> serde_json::Value {
        let p = state.inner().policy.current();
        let groups = state
            .inner()
            .device_groups
            .lock()
            .unwrap()
            .iter()
            .map(|(id, name)| serde_json::json!({ "id": id, "name": name }))
            .collect::<Vec<_>>();
        serde_json::json!({
            "managed": state.inner().policy.is_managed(),
            "last_refresh": state.inner().policy.last_refresh(),
            // 生效来源（org|group|device；null = 旧缓存/未知）
            "scope": state.inner().policy.last_scope(),
            "groups": groups,
            "policy": serde_json::to_value(&p).unwrap_or_default(),
        })
    }

    /// 同步设备所属分组（用已存控制面凭证；未配置或拉取失败时保留旧值）。
    #[tauri::command]
    async fn fetch_device_groups(state: tauri::State<'_, Arc<AppState>>) -> Result<usize, String> {
        let Some((base, token)) = state.inner().control_credentials() else {
            return Err("未配置控制面凭证".into());
        };
        let url = format!("{}/v1/groups/effective", base.trim_end_matches('/'));
        let resp = reqwest::Client::new()
            .get(&url)
            .header("Authorization", format!("Bearer {token}"))
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(|e| format!("分组同步失败: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("分组同步失败: HTTP {}", resp.status()));
        }
        #[derive(serde::Deserialize)]
        struct GroupBrief {
            id: String,
            name: String,
        }
        let groups: Vec<GroupBrief> = resp
            .json()
            .await
            .map_err(|e| format!("分组响应解析失败: {e}"))?;
        let count = groups.len();
        *state.inner().device_groups.lock().unwrap() =
            groups.into_iter().map(|g| (g.id, g.name)).collect();
        Ok(count)
    }

    /// 从控制面刷新企业策略（设备 token 仅经内存传递，不落日志）。
    /// 成功后持久化：base URL 入 settings，token 以 DPAPI/0600 保护文件存储
    /// （供离线刷新与审计上报使用；退出管理由管理员在控制面撤销设备）。
    #[tauri::command]
    async fn refresh_policy(
        state: tauri::State<'_, Arc<AppState>>,
        base_url: String,
        device_token: String,
    ) -> Result<serde_json::Value, String> {
        let manager = state.inner().policy.clone();
        let p = manager
            .refresh(&base_url, &device_token)
            .await
            .map_err(|e| e.to_string())?;
        let base = base_url.trim().to_string();
        let token = device_token.trim().as_bytes();
        {
            let db = state.inner().db().map_err(|e| e.to_string())?;
            db.execute(
                "INSERT INTO settings (key, value) VALUES ('control_url', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                rusqlite::params![base],
            )
            .map_err(|e| e.to_string())?;
        }
        let (bytes, _protected) = transora_core::identity::protect_key_bytes(token);
        write_secret_file(&state.inner().data_dir().join("control-token.bin"), &bytes)
            .map_err(|e| format!("保存凭证失败: {e}"))?;
        // 同步设备所属分组（失败不影响策略生效，仅提示）
        let st = state.inner();
        if st.control_credentials().is_some() {
            let url = format!("{}/v1/groups/effective", base.trim_end_matches('/'));
            let token = st.control_credentials().map(|(_, t)| t).unwrap_or_default();
            match reqwest::Client::new()
                .get(&url)
                .header("Authorization", format!("Bearer {token}"))
                .timeout(Duration::from_secs(10))
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    #[derive(serde::Deserialize)]
                    struct GroupBrief {
                        id: String,
                        name: String,
                    }
                    if let Ok(groups) = resp.json::<Vec<GroupBrief>>().await {
                        *st.device_groups.lock().unwrap() =
                            groups.into_iter().map(|g| (g.id, g.name)).collect();
                    }
                }
                _ => tracing::debug!("分组同步失败（保留旧值）"),
            }
        }
        Ok(serde_json::to_value(&p).unwrap_or_default())
    }

    /// 聚合读取设置（UI 初始化）。
    #[tauri::command]
    fn get_settings(state: tauri::State<'_, Arc<AppState>>) -> serde_json::Value {
        let s = state.inner();
        let read = |key: &str| -> Option<String> {
            s.db()
                .ok()?
                .query_row(
                    "SELECT value FROM settings WHERE key = ?1",
                    rusqlite::params![key],
                    |r| r.get::<_, String>(0),
                )
                .ok()
        };
        serde_json::json!({
            "relay_url": read("relay_url").unwrap_or_default(),
            "discovery_enabled": read("discovery_enabled").map(|v| v != "false").unwrap_or(true),
            "close_to_tray": read("close_to_tray").map(|v| v != "false").unwrap_or(true),
        })
    }

    /// 开关局域网发现（立即生效，无需重启）。
    #[tauri::command]
    fn set_discovery_enabled(
        state: tauri::State<'_, Arc<AppState>>,
        enabled: bool,
    ) -> Result<(), String> {
        let db = state.inner().db().map_err(|e| e.to_string())?;
        db.execute(
            "INSERT INTO settings (key, value) VALUES ('discovery_enabled', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![enabled.to_string()],
        )
        .map_err(|e| e.to_string())?;
        state
            .inner()
            .discovery_enabled
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    /// 设置设备别名（None/空串清除）。
    #[tauri::command]
    fn set_device_alias(
        state: tauri::State<'_, Arc<AppState>>,
        device_id: String,
        alias: Option<String>,
    ) -> Result<bool, String> {
        let db = state.inner().db().map_err(|e| e.to_string())?;
        devices::set_alias(&db, &device_id, alias.as_deref()).map_err(|e| e.to_string())
    }

    /// 收藏/取消收藏设备。
    #[tauri::command]
    fn set_device_favorite(
        state: tauri::State<'_, Arc<AppState>>,
        device_id: String,
        favorite: bool,
    ) -> Result<bool, String> {
        let db = state.inner().db().map_err(|e| e.to_string())?;
        devices::set_favorite(&db, &device_id, favorite).map_err(|e| e.to_string())
    }

    /// 清空全部传输历史。
    #[tauri::command]
    fn clear_history(state: tauri::State<'_, Arc<AppState>>) -> Result<usize, String> {
        let db = state.inner().db().map_err(|e| e.to_string())?;
        transfers::clear_all(&db).map_err(|e| e.to_string())
    }

    /// 设置浏览器邀请链接前缀（V1.1；如部署的 Web 客户端地址）。
    #[tauri::command]
    fn set_invite_link_base(
        state: tauri::State<'_, Arc<AppState>>,
        link_base: String,
    ) -> Result<(), String> {
        let db = state.inner().db().map_err(|e| e.to_string())?;
        db.execute(
            "INSERT INTO settings (key, value) VALUES ('invite_link_base', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![link_base.trim()],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 设备组列表。
    #[tauri::command]
    fn list_groups(state: tauri::State<'_, Arc<AppState>>) -> Result<serde_json::Value, String> {
        let db = state.inner().db().map_err(|e| e.to_string())?;
        let groups = transora_core::store::groups::list(&db).map_err(|e| e.to_string())?;
        Ok(serde_json::json!(groups))
    }

    /// 创建设备组。
    #[tauri::command]
    fn create_group(
        state: tauri::State<'_, Arc<AppState>>,
        name: String,
    ) -> Result<String, String> {
        let db = state.inner().db().map_err(|e| e.to_string())?;
        transora_core::store::groups::create(&db, &name).map_err(|e| e.to_string())
    }

    /// 删除设备组。
    #[tauri::command]
    fn delete_group(
        state: tauri::State<'_, Arc<AppState>>,
        group_id: String,
    ) -> Result<bool, String> {
        let db = state.inner().db().map_err(|e| e.to_string())?;
        transora_core::store::groups::delete(&db, &group_id).map_err(|e| e.to_string())
    }

    /// 设备加入组。
    #[tauri::command]
    fn add_device_to_group(
        state: tauri::State<'_, Arc<AppState>>,
        group_id: String,
        device_id: String,
    ) -> Result<bool, String> {
        let db = state.inner().db().map_err(|e| e.to_string())?;
        transora_core::store::groups::add_device(&db, &group_id, &device_id)
            .map_err(|e| e.to_string())
    }

    /// 设备移出组。
    #[tauri::command]
    fn remove_device_from_group(
        state: tauri::State<'_, Arc<AppState>>,
        group_id: String,
        device_id: String,
    ) -> Result<bool, String> {
        let db = state.inner().db().map_err(|e| e.to_string())?;
        transora_core::store::groups::remove_device(&db, &group_id, &device_id)
            .map_err(|e| e.to_string())
    }

    /// 导出历史 JSON 到指定路径。
    #[tauri::command]
    fn export_history(
        state: tauri::State<'_, Arc<AppState>>,
        path: String,
    ) -> Result<usize, String> {
        let db = state.inner().db().map_err(|e| e.to_string())?;
        let json = transfers::export_json(&db).map_err(|e| e.to_string())?;
        std::fs::write(&path, json.as_bytes()).map_err(|e| e.to_string())?;
        Ok(json.len())
    }

    /// 生成浏览器一次性邀请（V1.1）。
    /// `link_base` 为 Web 客户端地址（如 `http://localhost:1421/?t=` 或 `transora://join`）。
    #[tauri::command]
    fn create_browser_invite(
        state: tauri::State<'_, Arc<AppState>>,
        link_base: Option<String>,
    ) -> serde_json::Value {
        // 前缀优先级：命令参数 > settings 表（用户可配置）> 占位默认
        let base = link_base
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                state
                    .inner()
                    .db()
                    .ok()
                    .and_then(|db| {
                        db.query_row(
                            "SELECT value FROM settings WHERE key = 'invite_link_base'",
                            [],
                            |r| r.get::<_, String>(0),
                        )
                        .ok()
                    })
                    .filter(|v| !v.trim().is_empty())
            })
            .unwrap_or_else(|| "http://localhost:1421/".to_string());
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let invite = state
            .inner()
            .browser_sessions
            .lock()
            .unwrap()
            .create_invite(now, "invite");
        // 完整邀请链接：token + 桌面端 ID + Relay 地址（浏览器据此连接）
        let s = state.inner();
        let base_trim = base.trim_end_matches(['/', '?']);
        let link = format!(
            "{base_trim}?t={}&d={}{}",
            invite.token,
            s.identity.device_id(),
            s.relay_url
                .as_ref()
                .map(|r| format!("&r={}", urlencode(r)))
                .unwrap_or_default(),
        );
        serde_json::json!({
            "token": invite.token,
            "link": link,
            "expires_at": invite.expires_at,
        })
    }

    /// 活跃浏览器会话列表。
    #[tauri::command]
    fn list_browser_sessions(state: tauri::State<'_, Arc<AppState>>) -> Vec<serde_json::Value> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        state
            .inner()
            .browser_sessions
            .lock()
            .unwrap()
            .active_sessions(now)
            .into_iter()
            .map(|s| {
                serde_json::json!({
                    "session_id": s.session_id,
                    "browser": s.browser,
                    "created_at": s.created_at,
                    "expires_at": s.expires_at,
                })
            })
            .collect()
    }

    /// 撤销浏览器会话（立即关闭其连接）。
    #[tauri::command]
    fn revoke_browser_session(
        state: tauri::State<'_, Arc<AppState>>,
        session_id: String,
    ) -> Result<(), String> {
        let s = state.inner();
        let existed = s.browser_sessions.lock().unwrap().revoke(&session_id);
        if !existed {
            return Err("会话不存在".into());
        }
        if let Some(conn) = s.browser_conns.lock().unwrap().remove(&session_id) {
            conn.close(0u32.into(), b"revoked");
        }
        Ok(())
    }

    /// 关闭窗口时是否驻留托盘（立即生效；false 时关闭窗口即退出）。
    #[tauri::command]
    fn set_close_to_tray(
        state: tauri::State<'_, Arc<AppState>>,
        enabled: bool,
    ) -> Result<(), String> {
        let db = state.inner().db().map_err(|e| e.to_string())?;
        db.execute(
            "INSERT INTO settings (key, value) VALUES ('close_to_tray', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![enabled.to_string()],
        )
        .map_err(|e| e.to_string())?;
        state
            .inner()
            .close_to_tray
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    /// 传输历史。
    #[tauri::command]
    fn list_transfers(
        state: tauri::State<'_, Arc<AppState>>,
        limit: Option<u32>,
    ) -> Result<Vec<serde_json::Value>, String> {
        let db = state.inner().db().map_err(|e| e.to_string())?;
        transfers::list_recent(&db, limit.unwrap_or(50).max(1) as usize).map_err(|e| e.to_string())
    }
}
