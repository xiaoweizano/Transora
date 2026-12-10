//! 协议 v2（多流并发）集成测试：真实 iroh 本地直连。

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, RelayMode, SecretKey, TransportAddr};
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;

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

async fn connect_with(dialer: &Endpoint, target: &Endpoint) -> iroh::endpoint::Connection {
    let addrs: Vec<TransportAddr> = target
        .addr()
        .ip_addrs()
        .map(|a| TransportAddr::Ip(*a))
        .collect();
    let addr = EndpointAddr::from_parts(target.id(), addrs);
    dialer
        .connect(addr, TRANSFER_V2_ALPN)
        .await
        .expect("connect")
}

fn write_random(path: &std::path::Path, len: usize) -> Vec<u8> {
    use rand::Rng;
    let mut rng = rand::rng();
    let data: Vec<u8> = (0..len).map(|_| rng.random()).collect();
    std::fs::write(path, &data).unwrap();
    data
}

async fn spawn_receiver(
    recv_endpoint: &Endpoint,
    base_dir: std::path::PathBuf,
) -> oneshot::Receiver<
    transora_core::error::Result<(
        transora_core::connectivity::transfer::TaskOutcome,
        Vec<String>,
    )>,
> {
    let (tx, rx) = oneshot::channel();
    let ep = recv_endpoint.clone();
    tokio::spawn(async move {
        let conn = ep.accept().await.unwrap().accept().unwrap().await.unwrap();
        let result = run_recv_v2(&conn, &base_dir, |_ctx: IncomingContext| {
            Box::pin(async { AcceptPolicy::Accept })
        })
        .await;
        let _ = tx.send(result);
    });
    rx
}

#[tokio::test(flavor = "multi_thread")]
async fn multi_file_concurrent_transfer() {
    let dialer = make_endpoint().await;
    let receiver = make_endpoint().await;
    let base = tempfile::tempdir().unwrap();
    let src_dir = tempfile::tempdir().unwrap();

    // 10 × 256 KiB（触发并发窗口与多轮调度）
    let mut files = Vec::new();
    let mut contents = Vec::new();
    for i in 0..10 {
        let p = src_dir.path().join(format!("f{i}.bin"));
        let c = write_random(&p, 256 * 1024);
        files.push((p, format!("f{i}.bin")));
        contents.push(c);
    }

    let rx = spawn_receiver(&receiver, base.path().to_path_buf()).await;
    let conn = connect_with(&dialer, &receiver).await;
    let mut progress_events = 0;
    let outcome = run_send_v2(&conn, "v2-multi-1", files, |_p| {
        progress_events += 1;
    })
    .await
    .expect("send v2");
    assert!(outcome.verified, "全部文件校验必须通过");
    assert_eq!(progress_events, 10, "每个文件一次进度事件");

    let recv = rx.await.unwrap().expect("recv v2");
    assert!(recv.0.verified);
    assert_eq!(recv.1.len(), 10);
    for (i, c) in contents.iter().enumerate() {
        let got = std::fs::read(base.path().join(format!("f{i}.bin"))).unwrap();
        assert_eq!(&got, c, "f{i}.bin 内容一致");
    }
    dialer.close().await;
    receiver.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn single_file_v2_roundtrip() {
    let dialer = make_endpoint().await;
    let receiver = make_endpoint().await;
    let base = tempfile::tempdir().unwrap();
    let src_dir = tempfile::tempdir().unwrap();

    let p = src_dir.path().join("one.bin");
    let content = write_random(&p, 512 * 1024);
    let rx = spawn_receiver(&receiver, base.path().to_path_buf()).await;
    let conn = connect_with(&dialer, &receiver).await;
    let outcome = run_send_v2(&conn, "v2-single-1", vec![(p, "one.bin".into())], |_| {})
        .await
        .expect("send");
    assert!(outcome.verified);
    let _ = rx.await.unwrap().expect("recv");
    assert_eq!(std::fs::read(base.path().join("one.bin")).unwrap(), content);
    dialer.close().await;
    receiver.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn v2_resume_from_partial() {
    let dialer = make_endpoint().await;
    let receiver = make_endpoint().await;
    let base = tempfile::tempdir().unwrap();
    let src_dir = tempfile::tempdir().unwrap();

    let p = src_dir.path().join("resume.bin");
    let content = write_random(&p, 512 * 1024);
    // 预置 200 KiB .part
    std::fs::write(
        base.path().join("resume.bin.part"),
        &content[..200 * 1024],
    )
    .unwrap();

    let rx = spawn_receiver(&receiver, base.path().to_path_buf()).await;
    let conn = connect_with(&dialer, &receiver).await;
    let outcome = run_send_v2(&conn, "v2-resume-1", vec![(p, "resume.bin".into())], |p| {
        assert_eq!(p.resumed, 200 * 1024, "应收到续传 offset");
    })
    .await
    .expect("send");
    assert!(outcome.verified, "续传校验通过");
    let _ = rx.await.unwrap().expect("recv");
    assert_eq!(
        std::fs::read(base.path().join("resume.bin")).unwrap(),
        content
    );
    assert!(!base.path().join("resume.bin.part").exists());
    dialer.close().await;
    receiver.close().await;
}

#[test]
fn sha_helper_matches() {
    // 保证测试辅助函数与协议假设一致（防误用）
    assert_eq!(
        hex::encode(Sha256::digest(b"x")).len(),
        64,
        "SHA-256 hex 长度"
    );
}