//! 协议兼容回退集成测试：新客户端（connect_transfer）连接仅支持 v1 的旧端点。
//!
//! 验证协议文档 §11 的 v1 保留策略：connect_transfer 在 v2 被拒后
//! 自动回退 v1 并完成传输。

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, RelayMode, SecretKey, TransportAddr};
use tokio::sync::oneshot;

use transora_core::connectivity::connect_transfer;
use transora_core::connectivity::transfer::{run_recv, run_send, AcceptPolicy, IncomingContext};
use transora_core::TRANSFER_ALPN;

/// 旧版端点：只注册 v1 ALPN（模拟未升级的旧客户端）。
async fn make_v1_only_endpoint() -> Endpoint {
    Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::generate())
        .alpns(vec![TRANSFER_ALPN.to_vec()])
        .relay_mode(RelayMode::Disabled)
        .bind()
        .await
        .expect("bind")
}

#[tokio::test(flavor = "multi_thread")]
async fn new_client_falls_back_to_v1_for_legacy_peer() {
    let legacy = make_v1_only_endpoint().await;
    let base = tempfile::tempdir().unwrap();
    let src_dir = tempfile::tempdir().unwrap();

    let content = b"legacy compat payload";

    // 旧端点（v1 接收端）
    let (tx, rx) = oneshot::channel();
    {
        let ep = legacy.clone();
        let base_dir = base.path().to_path_buf();
        tokio::spawn(async move {
            // 旧端点会拒绝 v2 ALPN 握手（NoApplicationProtocol）——容错跳过，
            // 直到回退后的 v1 连接到来
            let mut handled = false;
            let mut tx = Some(tx);
            while !handled {
                let Some(incoming) = ep.accept().await else {
                    return;
                };
                let Ok(accepting) = incoming.accept() else {
                    continue;
                };
                let Ok(conn) = accepting.await else { continue };
                if conn.alpn() != TRANSFER_ALPN {
                    continue;
                }
                let result = run_recv(&conn, &base_dir, |_ctx: IncomingContext| {
                    Box::pin(async { AcceptPolicy::Accept })
                })
                .await;
                if let Some(s) = tx.take() {
                    let _ = s.send(result);
                }
                handled = true;
            }
        });
    }

    // 新客户端（connect_transfer，含 v2+v1 双 ALPN）：v2 被拒 → 回退 v1
    let dialer = {
        Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::generate())
            .alpns(vec![
                TRANSFER_ALPN.to_vec(),
                transora_core::TRANSFER_V2_ALPN.to_vec(),
            ])
            .relay_mode(RelayMode::Disabled)
            .bind()
            .await
            .expect("bind dialer")
    };
    let (conn, version) = {
        let addrs: Vec<TransportAddr> = legacy
            .addr()
            .ip_addrs()
            .map(|a| TransportAddr::Ip(*a))
            .collect();
        let addr = EndpointAddr::from_parts(legacy.id(), addrs);
        connect_transfer(&dialer, addr)
            .await
            .expect("回退后连接必须成功")
    };
    assert_eq!(
        version,
        transora_core::connectivity::TransferVersion::V1,
        "对端仅 v1 时必须回退到 v1"
    );

    // v1 传输
    let src = src_dir.path().join("compat.bin");
    std::fs::write(&src, content).unwrap();
    let outcome = run_send(&conn, "compat-1", vec![(src, "compat.bin".into())], |_| {})
        .await
        .expect("v1 发送必须成功");
    assert!(outcome.verified);
    let recv = rx.await.unwrap().expect("v1 接收");
    assert!(recv.0.verified);
    assert_eq!(
        std::fs::read(base.path().join("compat.bin")).unwrap(),
        content
    );
    dialer.close().await;
    legacy.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn fallback_to_v2_peer_uses_v2() {
    // 对照：对端支持 v2 时 connect_transfer 协商 v2（不回退）
    let peer = {
        Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::generate())
            .alpns(vec![transora_core::TRANSFER_V2_ALPN.to_vec()])
            .relay_mode(RelayMode::Disabled)
            .bind()
            .await
            .expect("bind v2 peer")
    };
    let dialer = {
        Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::generate())
            .alpns(vec![
                TRANSFER_ALPN.to_vec(),
                transora_core::TRANSFER_V2_ALPN.to_vec(),
            ])
            .relay_mode(RelayMode::Disabled)
            .bind()
            .await
            .expect("bind dialer")
    };
    // 对端必须 accept 才能完成握手（iroh：未 poll accept 的连接不会建立）
    {
        let ep = peer.clone();
        tokio::spawn(async move {
            if let Some(incoming) = ep.accept().await {
                if let Ok(accepting) = incoming.accept() {
                    let _ = accepting.await;
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                }
            }
        });
    }
    let (_conn, version) = {
        let addrs: Vec<TransportAddr> = peer
            .addr()
            .ip_addrs()
            .map(|a| TransportAddr::Ip(*a))
            .collect();
        let addr = EndpointAddr::from_parts(peer.id(), addrs);
        connect_transfer(&dialer, addr).await.expect("connect")
    };
    assert_eq!(
        version,
        transora_core::connectivity::TransferVersion::V2,
        "对端支持 v2 时应协商 v2"
    );
    dialer.close().await;
    peer.close().await;
}
