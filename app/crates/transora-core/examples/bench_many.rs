//! 多文件传输基准（协议 v2 并发多流 vs 旧单流）。
//!
//! 用法：cargo run -p transora-core --example bench_many --release -- [文件数=100] [每文件 KiB=1024]

use std::time::Instant;

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, RelayMode, SecretKey, TransportAddr};
use transora_core::connectivity::transfer::{
    run_recv_v2, run_send_v2, AcceptPolicy, IncomingContext,
};
use transora_core::TRANSFER_V2_ALPN;

async fn make_endpoint() -> Endpoint {
    Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::generate())
        .alpns(vec![TRANSFER_V2_ALPN.to_vec()])
        .relay_mode(RelayMode::Disabled)
        .bind()
        .await
        .expect("bind")
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> anyhow::Result<()> {
    let count: usize = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(100);
    let kib: usize = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(1024);
    let size = kib * 1024;

    let src_dir = tempfile::tempdir()?;
    println!("生成 {count} 个 {kib} KiB 文件…");
    let mut files = Vec::with_capacity(count);
    {
        use rand::Rng;
        let mut rng = rand::rng();
        for i in 0..count {
            let p = src_dir.path().join(format!("f{i}.bin"));
            std::fs::write(
                &p,
                (0..size).map(|_| rng.random::<u8>()).collect::<Vec<u8>>(),
            )?;
            files.push(p);
        }
    }

    let dialer = make_endpoint().await;
    let receiver = make_endpoint().await;
    let base = tempfile::tempdir()?;
    let base_dir = base.path().to_path_buf();

    let recv_task = {
        let receiver = receiver.clone();
        tokio::spawn(async move {
            let conn = receiver
                .accept()
                .await
                .unwrap()
                .accept()
                .unwrap()
                .await
                .unwrap();
            run_recv_v2(&conn, &base_dir, |_ctx: IncomingContext| {
                Box::pin(async { AcceptPolicy::Accept })
            })
            .await
        })
    };

    let addrs: Vec<TransportAddr> = receiver
        .addr()
        .ip_addrs()
        .map(|a| TransportAddr::Ip(*a))
        .collect();
    let addr = EndpointAddr::from_parts(receiver.id(), addrs);
    let conn = dialer.connect(addr, TRANSFER_V2_ALPN).await?;

    let task_files: Vec<(std::path::PathBuf, String)> = files
        .iter()
        .enumerate()
        .map(|(i, p)| (p.clone(), format!("f{i}.bin")))
        .collect();
    let total_bytes = (size * count) as u64;

    let t = Instant::now();
    let outcome = run_send_v2(&conn, "bench-many", task_files, |_| {}).await?;
    let elapsed = t.elapsed().as_secs_f64();
    let recv = recv_task.await??;

    println!(
        "传输完成: {} 个文件 ({:.1} MiB) / {elapsed:.2}s = {:.1} MiB/s（并发 4 流）",
        count,
        total_bytes as f64 / 1024.0 / 1024.0,
        total_bytes as f64 / 1024.0 / 1024.0 / elapsed,
    );
    println!(
        "verified: send={} recv={}",
        outcome.verified, recv.0.verified
    );
    dialer.close().await;
    receiver.close().await;
    Ok(())
}
