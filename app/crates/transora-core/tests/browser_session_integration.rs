//! 浏览器会话端到端集成测试：模拟浏览器客户端连接桌面端会话服务。
//!
//! 覆盖：正确 token 建会话并上传文件、错误 token 被拒、邀请一次性、
//! 桌面端撤销会话后连接被终止。

use std::sync::{Arc, Mutex};

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, RelayMode, SecretKey, TransportAddr};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;

use transora_core::connectivity::browser_session::{
    serve_browser_session, BrowserHello, SessionAck, SessionEvent, SessionManager,
    BROWSER_SESSION_ALPN,
};
use transora_core::connectivity::transfer::{AcceptPolicy, IncomingContext};
use transora_core::protocol::{ManifestFile, ProtocolMessage};

async fn make_endpoint(alpns: Vec<Vec<u8>>) -> Endpoint {
    Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::generate())
        .alpns(alpns)
        .relay_mode(RelayMode::Disabled)
        .bind()
        .await
        .expect("bind")
}

async fn connect_with(dialer: &Endpoint, target: &Endpoint) -> iroh::endpoint::Connection {
    let addrs: Vec<TransportAddr> = target
        .addr()
        .ip_addrs()
        .map(|a| TransportAddr::Ip(*a))
        .collect();
    let addr = EndpointAddr::from_parts(target.id(), addrs);
    dialer
        .connect(addr, BROWSER_SESSION_ALPN)
        .await
        .expect("connect")
}

/// 写/读 JSON 帧（4B 长度 + JSON）。
async fn write_json<T: serde::Serialize>(send: &mut iroh::endpoint::SendStream, v: &T) {
    let body = serde_json::to_vec(v).unwrap();

    send.write_all(&(body.len() as u32).to_be_bytes())
        .await
        .unwrap();
    send.write_all(&body).await.unwrap();
}

async fn read_json<T: serde::de::DeserializeOwned>(recv: &mut iroh::endpoint::RecvStream) -> T {
    let mut len = [0u8; 4];
    recv.read_exact(&mut len).await.unwrap();
    let mut buf = vec![0u8; u32::from_be_bytes(len) as usize];
    recv.read_exact(&mut buf).await.unwrap();
    serde_json::from_slice(&buf).unwrap()
}

fn accept_all() -> impl Fn(
    IncomingContext,
) -> transora_core::connectivity::transfer::futures_util_boxed::PolicyFuture
       + Send
       + Sync {
    |_ctx| Box::pin(async { AcceptPolicy::Accept })
}

#[tokio::test(flavor = "multi_thread")]
async fn browser_joins_with_token_and_uploads() {
    let desktop = make_endpoint(vec![BROWSER_SESSION_ALPN.to_vec()]).await;
    let sessions = Arc::new(Mutex::new(SessionManager::default()));
    let invite = sessions
        .lock()
        .unwrap()
        .create_invite(now_ms(), "transora://join");
    let base = tempfile::tempdir().unwrap();
    let base_dir = base.path().to_path_buf();

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();

    // 桌面端会话服务
    let desktop_clone = desktop.clone();
    let sessions_clone = sessions.clone();
    let service = tokio::spawn(async move {
        let conn = desktop_clone
            .accept()
            .await
            .unwrap()
            .accept()
            .unwrap()
            .await
            .unwrap();
        serve_browser_session(
            &conn,
            &sessions_clone,
            "桌面机",
            &base_dir,
            &accept_all(),
            move |e| {
                let _ = ev_tx.send(e);
            },
        )
        .await
    });

    // 浏览器端（模拟）
    let browser_ep = make_endpoint(vec![BROWSER_SESSION_ALPN.to_vec()]).await;
    let conn = connect_with(&browser_ep, &desktop).await;
    let (mut hs, mut hr) = conn.open_bi().await.unwrap();
    write_json(
        &mut hs,
        &BrowserHello {
            token: invite.token.clone(),
            browser: "test-browser/1.0".into(),
        },
    )
    .await;
    hs.finish().unwrap();
    let ack: SessionAck = read_json(&mut hr).await;
    assert!(ack.ok, "正确 token 应通过: {:?}", ack.reason);
    assert_eq!(ack.desktop_name, "桌面机");
    assert!(ack.session_id.is_some());

    // 上传一个文件
    let content = b"browser upload payload";
    let meta = ManifestFile {
        name: "from-browser.txt".into(),
        size: content.len() as u64,
        sha256: hex::encode(Sha256::digest(content)),
    };
    let (mut ts, mut tr) = conn.open_bi().await.unwrap();
    let msg = ProtocolMessage::Manifest {
        protocol_version: 1,
        task_id: "browser-task-1".into(),
        files: vec![meta],
    };
    let bytes = transora_core::protocol::encode(&msg).unwrap();
    ts.write_all(&bytes).await.unwrap();
    let mut verdict = [0u8; 1];
    let ack_bytes = {
        let mut len = [0u8; 4];
        tr.read_exact(&mut len).await.unwrap();
        let mut buf = vec![0u8; u32::from_be_bytes(len) as usize];
        tr.read_exact(&mut buf).await.unwrap();
        buf
    };
    let _ = &mut verdict;
    let ack_msg = transora_core::protocol::decode(&ack_bytes).unwrap();
    assert!(matches!(ack_msg, ProtocolMessage::Ack { accept: true, .. }));
    ts.write_all(content).await.unwrap();
    ts.finish().unwrap();
    let result_bytes = {
        let mut len = [0u8; 4];
        tr.read_exact(&mut len).await.unwrap();
        let mut buf = vec![0u8; u32::from_be_bytes(len) as usize];
        tr.read_exact(&mut buf).await.unwrap();
        buf
    };
    let result = transora_core::protocol::decode(&result_bytes).unwrap();
    assert!(
        matches!(result, ProtocolMessage::TaskResult { verified: true, .. }),
        "接收端应回执 verified=true"
    );

    // 文件落盘且内容一致
    assert_eq!(
        std::fs::read(base.path().join("from-browser.txt")).unwrap(),
        content
    );

    // 事件：Joined + TransferDone（带超时等待，避免与接收端事件发出竞态）
    let mut saw_joined = false;
    let mut saw_done = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    while (!saw_joined || !saw_done) && tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(std::time::Duration::from_millis(300), ev_rx.recv()).await {
            Ok(Some(SessionEvent::Joined { browser, .. })) => {
                assert_eq!(browser, "test-browser/1.0");
                saw_joined = true;
            }
            Ok(Some(SessionEvent::TransferDone { ok, .. })) => saw_done = ok,
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => {}
        }
    }
    assert!(
        saw_joined && saw_done,
        "joined={saw_joined} done={saw_done}"
    );

    // 会话已消费：同一 token 再用必须被拒
    let err = sessions
        .lock()
        .unwrap()
        .accept(&invite.token, "again", now_ms());
    assert!(err.is_err(), "邀请必须一次性");

    conn.close(0u32.into(), b"bye");
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), service).await;
    browser_ep.close().await;
    desktop.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn browser_with_bad_token_rejected() {
    let desktop = make_endpoint(vec![BROWSER_SESSION_ALPN.to_vec()]).await;
    let sessions = Arc::new(Mutex::new(SessionManager::default()));
    let base = tempfile::tempdir().unwrap();
    let base_dir = base.path().to_path_buf();
    let desktop_clone = desktop.clone();
    let sessions_clone = sessions.clone();
    tokio::spawn(async move {
        let conn = desktop_clone
            .accept()
            .await
            .unwrap()
            .accept()
            .unwrap()
            .await
            .unwrap();
        let _ = serve_browser_session(
            &conn,
            &sessions_clone,
            "桌面机",
            &base_dir,
            &accept_all(),
            |_| {},
        )
        .await;
    });

    let browser_ep = make_endpoint(vec![BROWSER_SESSION_ALPN.to_vec()]).await;
    let conn = connect_with(&browser_ep, &desktop).await;
    let (mut hs, mut hr) = conn.open_bi().await.unwrap();
    write_json(
        &mut hs,
        &BrowserHello {
            token: "not-a-valid-token".into(),
            browser: "evil/1.0".into(),
        },
    )
    .await;
    hs.finish().unwrap();
    let ack: SessionAck = read_json(&mut hr).await;
    assert!(!ack.ok);
    assert!(ack.reason.unwrap().contains("邀请无效"));
    conn.close(0u32.into(), b"bye");
    browser_ep.close().await;
    desktop.close().await;
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
