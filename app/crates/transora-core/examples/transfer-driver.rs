//! 传输链路端到端驱动（CLI，不依赖 Tauri）：验证发现 → 连接 → manifest → 决策回执。
//!
//! 行为：监听发现广播 → 选定目标 → 发送指定文件（期待对端 UI 弹窗：
//! 60 秒无人响应则收到 Rejected —— 同样验证了整条协议链路）。
//!
//! 用法：
//!   cargo run -p transora-core --example transfer-driver -- <目标device_id> <文件路径>
use std::time::Duration;

use transora_core::connectivity::discovery;
use transora_core::identity::DeviceIdentity;

#[tokio::main(flavor = "multi_thread")]
async fn main() -> anyhow::Result<()> {
    let target_id = std::env::args()
        .nth(1)
        .expect("用法: transfer-driver <目标device_id> <文件路径>");
    let file = std::env::args().nth(2).expect("缺少文件路径");

    let identity = DeviceIdentity::generate("驱动测试机");
    let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .secret_key(identity.secret_key().clone())
        .alpns(vec![transora_core::TRANSFER_ALPN.to_vec()])
        .relay_mode(iroh::RelayMode::Disabled)
        .bind()
        .await?;
    println!("driver endpoint: {}", endpoint.id());

    // 监听发现广播，拿目标直连地址
    println!("监听发现广播…");
    let lsock = discovery::open_listen_socket()?;
    let mut target_addr = None;
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        if let Some(d) = discovery::poll_announce(&lsock, now)? {
            if d.payload.device_id == target_id {
                let addr = std::net::SocketAddr::new(d.source_ip, d.payload.quic_port);
                println!(
                    "发现目标: {} {} ({})",
                    target_id, addr, d.payload.display_name
                );
                target_addr = Some(addr);
                break;
            }
        }
    }
    let direct = target_addr.expect("20 秒内未发现目标设备（目标是否在运行？）");

    let remote: iroh::EndpointId = target_id.parse()?;
    let addr = iroh::EndpointAddr::from_parts(remote, vec![iroh::TransportAddr::Ip(direct)]);
    let t0 = std::time::Instant::now();
    let conn = endpoint.connect(addr, transora_core::TRANSFER_ALPN).await?;
    println!("连接成功 {}ms", t0.elapsed().as_millis());

    let rel = std::path::Path::new(&file)
        .file_name()
        .and_then(|n| n.to_str())
        .expect("非法文件名")
        .to_string();
    let files = vec![(std::path::PathBuf::from(&file), rel)];
    let result =
        transora_core::connectivity::transfer::run_send(&conn, "driver-task-1", files, |p| {
            println!("进度: {} {}/{}", p.file_name, p.done_bytes, p.total_bytes);
        })
        .await;
    match result {
        Ok(outcome) => println!("任务结果: verified={}", outcome.verified),
        Err(e) => println!("任务失败（预期行为之一：对端未在 UI 确认/拒绝）: {e}"),
    }
    endpoint.close().await;
    Ok(())
}
