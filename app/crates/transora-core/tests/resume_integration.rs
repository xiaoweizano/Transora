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

use transora_core::connectivity::transfer::{run_recv, run_send, AcceptPolicy, IncomingContext};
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
    done: oneshot::Sender<
        transora_core::error::Result<(
            transora_core::connectivity::transfer::TaskOutcome,
            Vec<String>,
        )>,
    >,
) {
    let recv_endpoint = recv_endpoint.clone();
    tokio::spawn(async move {
        let incoming = recv_endpoint.accept().await.expect("incoming");
        let conn = incoming.accept().expect("accepting").await.expect("conn");
        let result = run_recv(&conn, &base_dir, |_ctx: IncomingContext| {
            Box::pin(async { AcceptPolicy::Accept })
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
    dialer.connect(addr, TRANSFER_ALPN).await.expect("connect")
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
    let _meta = manifest_for("big.bin", &content);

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
    let _meta = manifest_for("small.bin", &content);

    // 损坏的 .part：比文件本身还大 → 必须从 0 重收（否则超收）
    let part = base.path().join("small.bin.part");
    std::fs::write(&part, vec![0xEE; 128 * 1024]).unwrap();

    let (tx, _rx) = oneshot::channel();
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
    let _meta = manifest_for("fresh.bin", &content);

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

/// 场景 4（真实中断）：发送中途断开连接（模拟网络中断/进程崩溃）→
/// 接收端保留 `.part` → 重试（同 task_id）→ 续传完成 → 校验通过。
#[tokio::test(flavor = "multi_thread")]
async fn interrupted_transfer_resumes_on_retry() {
    let dialer = make_endpoint().await;
    let receiver = make_endpoint().await;
    let base = tempfile::tempdir().unwrap();
    let src_dir = tempfile::tempdir().unwrap();

    // 64 MiB 随机文件（流水线写缓冲 8MB：足够大以保证中断发生在传输中途）
    let src = src_dir.path().join("interrupted.bin");
    let content = write_random_file(&src, 64 * 1024 * 1024);
    let _meta = manifest_for("interrupted.bin", &content);
    let task_id = "interrupt-retry-1";

    // ── 第一次传输：接受后在收流过程中被发送端强制断开 ──
    let (tx1, rx1) = oneshot::channel();
    {
        let recv_endpoint = receiver.clone();
        let base_dir = base.path().to_path_buf();
        tokio::spawn(async move {
            let incoming = recv_endpoint.accept().await.expect("incoming");
            let conn = incoming.accept().expect("accepting").await.expect("conn");
            let result = run_recv(&conn, &base_dir, |ctx: IncomingContext| {
                assert!(ctx.conflicts.is_empty());
                Box::pin(async { AcceptPolicy::Accept })
            })
            .await;
            let _ = tx1.send(result); // 预期 Err（连接中断）
        });
    }
    let conn = connect_to(&dialer, &receiver).await;
    let send_task = {
        let conn = conn.clone();
        let src = src.clone();
        tokio::spawn(async move {
            run_send(
                &conn,
                task_id,
                vec![(src, "interrupted.bin".into())],
                |_| {},
            )
            .await
        })
    };
    // 让传输跑起来：轮询等待接收端已写入 .part（进入收流阶段）再断开，
    // 避免中断发生在握手/manifest 阶段（那时还没有可续传进度）
    let part_probe = base.path().join("interrupted.bin.part");
    let mut saw_part = false;
    for _ in 0..500 {
        if part_probe.exists() {
            let sz = std::fs::metadata(&part_probe).unwrap().len();
            if sz > 0 {
                saw_part = true;
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        saw_part,
        "中断前必须观察到 .part 在增长（传输已进入收流阶段）"
    );
    conn.close(0u32.into(), b"network-interrupted");
    let send_result = send_task.await.expect("join").expect_err("发送端应报错");
    let recv_result = rx1.await.unwrap();
    assert!(
        send_result.to_string().contains("连接错误")
            || send_result.to_string().contains("发送数据失败")
            || send_result.to_string().contains("读取消息失败"),
        "{send_result}"
    );
    assert!(recv_result.is_err(), "接收端应报错");
    drop(send_result);
    drop(recv_result);

    // 中断后 .part 必须保留（可续传）
    let part = base.path().join("interrupted.bin.part");
    assert!(part.exists(), "中断后 .part 必须保留供续传");
    let part_size = std::fs::metadata(&part).unwrap().len();
    assert!(
        part_size > 0 && part_size < content.len() as u64,
        "残留部分应介于 0 与完整大小之间: {part_size}"
    );

    // ── 第二次传输：同 task_id 重试 → 续传完成 ──
    let (tx2, rx2) = oneshot::channel();
    {
        let recv_endpoint = receiver.clone();
        let base_dir = base.path().to_path_buf();
        tokio::spawn(async move {
            let incoming = recv_endpoint.accept().await.expect("incoming2");
            let conn = incoming.accept().expect("accepting2").await.expect("conn2");
            let result = run_recv(&conn, &base_dir, |ctx: IncomingContext| {
                // 接收端应探测到续传进度
                assert_eq!(ctx.resume.len(), 1, "重试时应探测到 .part 进度");
                assert_eq!(ctx.resume[0].offset, part_size);
                Box::pin(async { AcceptPolicy::Accept })
            })
            .await;
            let _ = tx2.send(result);
        });
    }
    let conn2 = connect_to(&dialer, &receiver).await;
    let outcome = run_send(
        &conn2,
        task_id,
        vec![(src.clone(), "interrupted.bin".into())],
        |p| {
            assert!(p.resumed > 0, "发送端应收到续传 offset");
        },
    )
    .await
    .expect("重试发送必须成功");
    assert!(outcome.verified, "续传完成必须校验通过");

    let recv2 = rx2.await.unwrap().expect("重试接收必须成功");
    assert!(recv2.0.verified);

    // 最终文件与源一致
    let final_content = std::fs::read(base.path().join("interrupted.bin")).unwrap();
    assert_eq!(final_content, content, "中断续传后的文件必须与源逐字节一致");
    assert!(!part.exists(), "完成后 .part 必须消失");
    dialer.close().await;
    receiver.close().await;
}
