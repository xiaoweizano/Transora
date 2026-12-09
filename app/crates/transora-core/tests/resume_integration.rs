//! 续传端到端集成测试：真实 iroh 本地直连。
//!
//! 场景 1（主路径）：接收端存在部分 `.part`（模拟上次中断）→ 发送端按
//! Ack offset 续传 → 全文件 SHA-256 校验通过。
//! 场景 2：`.part` 超过文件大小（损坏）→ 从 0 重收。
//! 场景 3：无 `.part` → 全量传输（回归）。

use std::io::Write;
use std::path::PathBuf;

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, RelayMode, SecretKey, TransportAddr};
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;

use transora_core::connectivity::transfer::{run_recv, run_send};
use transora_core::protocol::ManifestFile;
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

fn write_random_file(path: &std::path::Path, len: usize) -> Vec<u8> {
    use rand::Rng;
    let mut rng = rand::rng();
    let data: Vec<u8> = (0..len).map(|_| rng.random()).collect();
    let mut f = std::fs::File::create(path).unwrap();
    f.write_all(&data).unwrap();
    data
}

fn manifest_for(name: &str, content: &[u8]) -> ManifestFile {
    ManifestFile {
        name: name.into(),
        size: content.len() as u64,
        sha256: hex::encode(Sha256::digest(content)),
    }
}

/// 启动接收端任务：accept 一次连接并 run_recv（自动接受）。
async fn spawn_receiver(
    recv_endpoint: &Endpoint,
    base_dir: PathBuf,
    done: oneshot::Sender<transora_core::error::Result<(transora_core::connectivity::transfer::TaskOutcome, Vec<String>)>>,
) {
    let recv_endpoint = recv_endpoint.clone();
    tokio::spawn(async move {
        let incoming = recv_endpoint.accept().await.expect("incoming");
        let conn = incoming.accept().expect("accepting").await.expect("conn");
        let result = run_recv(&conn, &base_dir, |_manifest, _resume| {
            Box::pin(async { true })
        })
        .await;
        let _ = done.send(result);
    });
}

async fn connect_to(dialer: &Endpoint, target: &Endpoint) -> iroh::endpoint::Connection {
    let addrs: Vec<TransportAddr> = target
        .addr()
        .ip_addrs()
        .map(|a| TransportAddr::Ip(*a))
        .collect();
    let addr = EndpointAddr::from_parts(target.id(), addrs);
    dialer
        .connect(addr, TRANSFER_ALPN)
        .await
        .expect("connect")
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_from_partial_part_file() {
    let dialer = make_endpoint().await;
    let receiver = make_endpoint().await;
    let base = tempfile::tempdir().unwrap();
    let src_dir = tempfile::tempdir().unwrap();

    // 源文件：1 MiB 随机
    let src = src_dir.path().join("big.bin");
    let content = write_random_file(&src, 1024 * 1024);
    let meta = manifest_for("big.bin", &content);

    // 模拟上次中断：接收目录已有前 300 KiB 的 .part
    let part = base.path().join("big.bin.part");
    std::fs::write(&part, &content[..300 * 1024]).unwrap();

    let (tx, rx) = oneshot::channel();
    spawn_receiver(&receiver, base.path().to_path_buf(), tx).await;

    let conn = connect_to(&dialer, &receiver).await;
    let outcome = run_send(
        &conn,
        "resume-test-1",
        vec![(src.clone(), "big.bin".into())],
        |_| {},
    )
    .await
    .expect("send must succeed");
    assert!(outcome.verified, "续传后校验必须通过");

    let recv_result = rx.await.unwrap().expect("recv must succeed");
    assert!(recv_result.0.verified);

    // 最终文件与源一致，.part 消失
    let final_path = base.path().join("big.bin");
    let final_content = std::fs::read(&final_path).unwrap();
    assert_eq!(final_content.len(), content.len());
    assert_eq!(final_content, content, "续传后的文件必须与源逐字节一致");
    assert!(!part.exists(), "完成后 .part 必须消失");
    dialer.close().await;
    receiver.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn oversized_part_file_resets() {
    let dialer = make_endpoint().await;
    let receiver = make_endpoint().await;
    let base = tempfile::tempdir().unwrap();
    let src_dir = tempfile::tempdir().unwrap();

    let src = src_dir.path().join("small.bin");
    let content = write_random_file(&src, 64 * 1024);
    let meta = manifest_for("small.bin", &content);

    // 损坏的 .part：比文件本身还大 → 必须从 0 重收（否则超收）
    let part = base.path().join("small.bin.part");
    std::fs::write(&part, vec![0xEE; 128 * 1024]).unwrap();

    let (tx, rx) = oneshot::channel();
    spawn_receiver(&receiver, base.path().to_path_buf(), tx).await;

    let conn = connect_to(&dialer, &receiver).await;
    let outcome = run_send(
        &conn,
        "oversize-test-1",
        vec![(src.clone(), "small.bin".into())],
        |_| {},
    )
    .await
    .expect("send must succeed");
    assert!(outcome.verified);

    let final_content = std::fs::read(base.path().join("small.bin")).unwrap();
    assert_eq!(final_content, content, "损坏 .part 必须被正确重收");
    dialer.close().await;
    receiver.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn fresh_transfer_full_flow() {
    let dialer = make_endpoint().await;
    let receiver = make_endpoint().await;
    let base = tempfile::tempdir().unwrap();
    let src_dir = tempfile::tempdir().unwrap();

    let src = src_dir.path().join("fresh.bin");
    let content = write_random_file(&src, 256 * 1024);
    let meta = manifest_for("fresh.bin", &content);

    let (tx, rx) = oneshot::channel();
    spawn_receiver(&receiver, base.path().to_path_buf(), tx).await;

    let conn = connect_to(&dialer, &receiver).await;
    let outcome = run_send(
        &conn,
        "fresh-test-1",
        vec![(src.clone(), "fresh.bin".into())],
        |_| {},
    )
    .await
    .expect("send must succeed");
    assert!(outcome.verified, "无续传时全量传输必须成功");
    let _ = rx.await.unwrap().expect("recv must succeed");
    assert_eq!(
        std::fs::read(base.path().join("fresh.bin")).unwrap(),
        content
    );
    dialer.close().await;
    receiver.close().await;
}

