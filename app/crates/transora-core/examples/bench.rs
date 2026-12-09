//! 大文件传输性能基准（同机双端，真实 iroh 直连）。
//!
//! 用法：
//!   cargo run -p transora-core --example bench -- [MiB=512]
//!
//! 输出：建连耗时、传输吞吐、SHA-256 校验结果。数据用于 Phase 2 性能基线
//! （Spike F 补充），不作为验收门槛——不同机器磁盘差异大。

use std::io::Write;
use std::time::Instant;

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, RelayMode, SecretKey, TransportAddr};
use transora_core::connectivity::transfer::{run_recv, run_send, AcceptPolicy, IncomingContext};
use transora_core::TRANSFER_ALPN;

async fn make_endpoint() -> Endpoint {
    Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::generate())
        .alpns(vec![TRANSFER_ALPN.to_vec()])
        .relay_mode(RelayMode::Disabled)
        .bind()
        .await
        .expect("bind endpoint")
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> anyhow::Result<()> {
    let mib: usize = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(512);
    let _size = mib * 1024 * 1024; // 预留：未来按字节数校验

    // 生成随机测试文件
    let src_dir = tempfile::tempdir()?;
    let src = src_dir.path().join("bench.bin");
    println!("生成 {mib} MiB 随机文件…");
    {
        use rand::Rng;
        let mut rng = rand::rng();
        let mut f = std::io::BufWriter::new(std::fs::File::create(&src)?);
        let mut chunk = vec![0u8; 1024 * 1024];
        for _ in 0..mib {
            rng.fill(&mut chunk[..]);
            f.write_all(&chunk)?;
        }
        f.flush()?;
    }

    let dialer = make_endpoint().await;
    let receiver = make_endpoint().await;
    let base = tempfile::tempdir()?;
    let base_dir = base.path().to_path_buf();

    // 接收端
    let recv_task = {
        let receiver = receiver.clone();
        tokio::spawn(async move {
            let incoming = receiver.accept().await.expect("incoming");
            let conn = incoming.accept().expect("accepting").await.expect("conn");
            run_recv(&conn, &base_dir, |_ctx: IncomingContext| {
                Box::pin(async { AcceptPolicy::Accept })
            })
            .await
        })
    };

    // 发送端
    let addrs: Vec<TransportAddr> = receiver
        .addr()
        .ip_addrs()
        .map(|a| TransportAddr::Ip(*a))
        .collect();
    let addr = EndpointAddr::from_parts(receiver.id(), addrs);
    let t0 = Instant::now();
    let conn = dialer.connect(addr, TRANSFER_ALPN).await?;
    let connect_ms = t0.elapsed().as_millis();

    let t1 = Instant::now();
    let outcome = run_send(
        &conn,
        "bench-1",
        vec![(src.clone(), "bench.bin".into())],
        |_| {},
    )
    .await?;
    let elapsed = t1.elapsed().as_secs_f64();

    let recv = recv_task.await??;
    let final_path = base.path().join("bench.bin");
    let src_meta = std::fs::metadata(&src)?;
    let dst_meta = std::fs::metadata(&final_path)?;

    println!("建连耗时: {connect_ms} ms");
    println!(
        "传输完成: {} MiB / {elapsed:.2}s = {:.1} MiB/s（含落盘+SHA-256）",
        mib,
        mib as f64 / elapsed
    );
    println!(
        "发送端 verified={} 接收端 verified={}",
        outcome.verified, recv.0.verified
    );
    println!(
        "大小一致: {} (源 {} 字节 / 目标 {} 字节)",
        src_meta.len() == dst_meta.len(),
        src_meta.len(),
        dst_meta.len()
    );
    dialer.close().await;
    receiver.close().await;
    Ok(())
}
