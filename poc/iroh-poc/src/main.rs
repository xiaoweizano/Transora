//! Transora Spike A PoC：iroh 1.6 连接建立、自托管 Relay 部署与文件传输验证。
//!
//! 三个子命令：
//! - `relay`：启动本地自托管 iroh-relay（HTTP 模式，127.0.0.1:3340）
//! - `recv`：接收端，accept 连接，读 manifest，收文件，SHA-256 校验，原子落盘
//! - `send`：发送端，读本地文件，连接接收端，发 manifest + 字节流
//!
//! 本代码仅用于 Phase 0 技术验证，不进入正式工程。

use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, anyhow, bail};
use clap::{Parser, Subcommand};
use iroh::endpoint::presets;
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, RelayUrl, SecretKey, TransportAddr,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

const ALPN: &[u8] = b"transora/spike-a/1";
const RELAY_PORT: u16 = 3340;
/// 接收端单文件大小上限（PoC 用，1 GiB）
const MAX_FILE_SIZE: u64 = 1024 * 1024 * 1024;
/// 单次任务文件数上限
const MAX_FILES: usize = 1024;
/// 接收缓冲区：1 MiB
const BUF_SIZE: usize = 1024 * 1024;

#[derive(Debug, Parser)]
#[command(name = "iroh-poc")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// 启动本地自托管 relay
    Relay,
    /// 接收端
    Recv {
        /// 使用本地 relay（http://127.0.0.1:3340）
        #[arg(long)]
        relay: bool,
        /// 输出目录
        #[arg(long, default_value = "out")]
        out_dir: PathBuf,
        /// 禁用直连地址公布（仅经 relay 可达，模拟受限网络）
        #[arg(long)]
        hide_addrs: bool,
    },
    /// 发送端
    Send {
        /// 对端 endpoint id
        #[arg(long)]
        id: String,
        /// 对端直连地址 ip:port（可选，多个用逗号分隔）
        #[arg(long)]
        ip: Option<String>,
        /// relay url（可选）
        #[arg(long)]
        relay: Option<String>,
        /// 要发送的文件（可多次出现）
        #[arg(long = "file", required = true)]
        files: Vec<PathBuf>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
    /// 协议版本，PoC 固定 1
    version: u32,
    /// 任务 ID（PoC 用随机 hex）
    task_id: String,
    files: Vec<ManifestFile>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ManifestFile {
    /// 文件名，不可信输入，接收端必须校验
    name: String,
    size: u64,
    sha256: String,
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run(cli.cmd))
}

async fn run(cmd: Cmd) -> anyhow::Result<()> {
    match cmd {
        Cmd::Relay => cmd_relay().await,
        Cmd::Recv {
            relay,
            out_dir,
            hide_addrs,
        } => cmd_recv(relay, out_dir, hide_addrs).await,
        Cmd::Send { id, ip, relay, files } => cmd_send(id, ip, relay, files).await,
    }
}

/// 子命令 relay：部署本地自托管 iroh-relay（验证 Relay 部署与纯转发运行能力）
async fn cmd_relay() -> anyhow::Result<()> {
    use iroh_relay::server::{RelayConfig, Server, ServerConfig};

    let bind = SocketAddr::from((Ipv4Addr::LOCALHOST, RELAY_PORT));
    let mut relay_cfg = RelayConfig::new(bind);
    // Spike A 限流验证：客户端下行限速 4 MiB/s（可按需调整）
    relay_cfg.limits.client_rx = Some(iroh_relay::server::ClientRateLimit::new(
        std::num::NonZeroU32::new(4 * 1024 * 1024).unwrap(),
    ));
    let mut server_cfg = ServerConfig::default();
    server_cfg.relay = Some(relay_cfg);
    let server = Server::spawn(server_cfg)
        .await
        .context("spawn relay server")?;
    println!("relay-listening http://{bind}");
    // PoC：常驻直到 Ctrl-C
    tokio::signal::ctrl_c().await?;
    server.shutdown().await?;
    Ok(())
}

async fn build_endpoint(relay: Option<&str>, hide_addrs: bool) -> anyhow::Result<Endpoint> {
    let secret_key = SecretKey::generate();
    let mut builder = Endpoint::builder(presets::Minimal)
        .secret_key(secret_key)
        .alpns(vec![ALPN.to_vec()]);
    builder = match relay {
        Some(url) => {
            let url: RelayUrl = url.parse().context("parse relay url")?;
            builder.relay_mode(RelayMode::Custom(RelayMap::from(url)))
        }
        None => builder.relay_mode(RelayMode::Disabled),
    };
    let endpoint = builder.bind().await?;
    Ok(endpoint)
}

/// 子命令 recv：接收端
async fn cmd_recv(relay: bool, out_dir: PathBuf, hide_addrs: bool) -> anyhow::Result<()> {
    let relay_url = relay.then(|| format!("http://127.0.0.1:{RELAY_PORT}"));
    let endpoint = build_endpoint(relay_url.as_deref(), hide_addrs).await?;
    // 注意：无 relay 模式下 online() 会永久阻塞（等待 home relay），
    // 因此不调用 online()；bind() 返回后本地地址与 accept 均已可用。
    let id = endpoint.id();
    println!("endpoint_id: {id}");
    let addr = endpoint.addr();
    if !hide_addrs {
        for a in addr.ip_addrs() {
            println!("direct_addr: {a}");
        }
    }
    if let Some(u) = addr.relay_urls().next() {
        println!("relay_url: {u}");
    }
    std::fs::create_dir_all(&out_dir).context("create out dir")?;

    while let Some(incoming) = endpoint.accept().await {
        let accepting = incoming.accept()?;
        let conn = accepting.await?;
        let remote = conn.remote_id();
        let t_connect = Instant::now();
        println!("conn_open remote={remote}");

        // 观测路径类型（direct / relay）
        let conn_watch = conn.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            let paths = conn_watch.paths();
            println!("path_state {paths:#?}");
        });

        let (mut send, mut recv) = conn.accept_bi().await?;
        // 读 manifest：4 字节大端长度 + JSON
        let mut len_buf = [0u8; 4];
        recv.read_exact(&mut len_buf).await?;
        let len = u32::from_be_bytes(len_buf) as usize;
        if len > 1 << 20 {
            bail!("manifest too large: {len}");
        }
        let mut buf = vec![0u8; len];
        recv.read_exact(&mut buf).await?;
        let manifest: Manifest =
            serde_json::from_slice(&buf).context("parse manifest")?;
        println!("manifest version={} task={} files={}", manifest.version, manifest.task_id, manifest.files.len());
        for f in &manifest.files {
            println!("manifest_file name={:?} size={} sha256={}", f.name, f.size, f.sha256);
        }

        // 校验 manifest：文件名安全 + 大小限制（Spike E 路径安全验证点）
        if manifest.files.len() > MAX_FILES {
            send.write_all(&[0x02]).await?;
            send.finish()?;
            bail!("too many files: {}", manifest.files.len());
        }
        for f in &manifest.files {
            if let Err(reason) = validate_file_name(&f.name) {
                println!("manifest_rejected name={:?} reason={reason}", f.name);
                send.write_all(&[0x02]).await?;
                send.finish()?;
                bail!("unsafe file name rejected");
            }
            if f.size > MAX_FILE_SIZE {
                send.write_all(&[0x02]).await?;
                send.finish()?;
                bail!("file too large: {}", f.name);
            }
        }

        // 接受
        let t_start = Instant::now();
        send.write_all(&[0x01]).await?;

        // 逐文件接收：写入临时文件，完成后校验并原子重命名
        let mut all_ok = true;
        for f in &manifest.files {
            match recv_file(&mut recv, &out_dir, f).await {
                Ok(()) => println!("file_done name={:?} verified=true", f.name),
                Err(e) => {
                    println!("file_failed name={:?} err={e:#}", f.name);
                    all_ok = false;
                    break;
                }
            }
        }

        // 回执：0x01 全部校验成功，0x03 校验失败（不得标记成功）
        send.write_all(&[if all_ok { 0x01 } else { 0x03 }]).await?;
        send.finish()?;
        // 等待回执送达后再结束本轮（避免过早 drop conn 丢失回执）
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;

        let elapsed = t_start.elapsed().as_secs_f64();
        let total: u64 = manifest.files.iter().map(|f| f.size).sum();
        println!(
            "task_result ok={all_ok} bytes={total} seconds={elapsed:.3} throughput_mbps={:.2} handshake_to_accept_ms={}",
            total as f64 / elapsed / (1024.0 * 1024.0),
            t_connect.elapsed().as_millis(),
        );
    }
    Ok(())
}

/// 校验远端文件名（Spike E：恶意 manifest / 路径穿越防护）
fn validate_file_name(name: &str) -> Result<(), &'static str> {
    if name.is_empty() {
        return Err("empty name");
    }
    if name.len() > 255 {
        return Err("name too long");
    }
    // 拒绝绝对路径与路径分隔符穿越
    let p = Path::new(name);
    if p.is_absolute() {
        return Err("absolute path");
    }
    for comp in p.components() {
        use std::path::Component;
        match comp {
            Component::Normal(_) => {}
            Component::ParentDir => return Err("path traversal '..'"),
            _ => return Err("path component not allowed"),
        }
    }
    // Windows 保留字符与控制字符。`/` 不在此列：允许相对子目录（文件夹传输），
    // 穿越由上面的 components 检查兜底；`\` 始终拒绝（Windows 分隔符，跨平台防混淆）
    if name.chars().any(|c| {
        matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\') || c.is_control()
    }) {
        return Err("illegal character");
    }
    Ok(())
}

/// Spike E 单测：恶意 manifest 文件名注入 / 路径穿越防护
#[cfg(test)]
mod tests {
    use super::validate_file_name;

    #[test]
    fn rejects_path_traversal() {
        assert!(validate_file_name("..").is_err());
        assert!(validate_file_name("../evil.txt").is_err());
        assert!(validate_file_name("a/../../evil.txt").is_err());
        assert!(validate_file_name("a\\..\\evil.txt").is_err());
    }

    #[test]
    fn rejects_absolute_paths() {
        assert!(validate_file_name("/etc/passwd").is_err());
        assert!(validate_file_name("C:\\Windows\\evil.txt").is_err());
        assert!(validate_file_name("\\evil.txt").is_err());
    }

    #[test]
    fn rejects_illegal_chars() {
        assert!(validate_file_name("a<").is_err());
        assert!(validate_file_name("a>").is_err());
        assert!(validate_file_name("a:").is_err());
        assert!(validate_file_name("a\\b").is_err());
        assert!(validate_file_name("a|b").is_err());
        assert!(validate_file_name("a\x01b").is_err());
    }

    #[test]
    fn rejects_empty_and_overlong() {
        assert!(validate_file_name("").is_err());
        assert!(validate_file_name(&"a".repeat(256)).is_err());
    }

    #[test]
    fn accepts_normal_names() {
        assert!(validate_file_name("hello.txt").is_ok());
        assert!(validate_file_name("中文文件 🦫.bin").is_ok());
        assert!(validate_file_name("a-b_c.v2.tar.gz").is_ok());
        assert!(validate_file_name("nested/dir/file.txt").is_ok(), "相对子目录应允许（仍受 out_dir 约束）");
    }
}

/// 接收单个文件：流式写临时文件 → SHA-256 校验 → 原子重命名
async fn recv_file(
    recv: &mut iroh::endpoint::RecvStream,
    out_dir: &Path,
    f: &ManifestFile,
) -> anyhow::Result<()> {
    let mut hasher = Sha256::new();
    let tmp_path = out_dir.join(format!("{}.part", f.name));
    let mut file = tokio::fs::File::create(&tmp_path)
        .await
        .with_context(|| format!("create tmp file {:?}", tmp_path))?;
    let mut remaining = f.size;
    let mut buf = vec![0u8; BUF_SIZE.min(f.size as usize).max(1)];
    while remaining > 0 {
        let n = buf.len().min(remaining as usize);
        recv.read_exact(&mut buf[..n]).await?;
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).await?;
        remaining -= n as u64;
    }
    file.flush().await?;
    file.sync_all().await?;
    drop(file);

    let got = hex::encode(hasher.finalize());
    if got != f.sha256 {
        // 校验失败：删除临时文件，不得标记成功
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return Err(anyhow!("sha256 mismatch: expected {} got {}", f.sha256, got));
    }
    let final_path = out_dir.join(&f.name);
    tokio::fs::rename(&tmp_path, &final_path)
        .await
        .with_context(|| format!("atomic rename to {:?}", final_path))?;
    Ok(())
}

/// 子命令 send：发送端
async fn cmd_send(
    id: String,
    ip: Option<String>,
    relay: Option<String>,
    files: Vec<PathBuf>,
) -> anyhow::Result<()> {
    let endpoint_id: EndpointId = id
        .parse()
        .with_context(|| format!("parse endpoint id {id}"))?;
    let mut addrs = Vec::new();
    if let Some(ips) = ip {
        for s in ips.split(',') {
            let sa: SocketAddr = s.trim().parse().with_context(|| format!("parse ip {s}"))?;
            addrs.push(TransportAddr::Ip(sa));
        }
    }
    if let Some(u) = &relay {
        let url: RelayUrl = u.parse().context("parse relay url")?;
        addrs.push(TransportAddr::Relay(url));
    }
    let endpoint = build_endpoint(relay.as_deref(), false).await?;
    println!("self_id: {}", endpoint.id());

    // 收集文件与 SHA-256
    let mut manifest_files = Vec::new();
    for p in &files {
        let meta = std::fs::metadata(p).with_context(|| format!("stat {}", p.display()))?;
        if !meta.is_file() {
            bail!("{} is not a regular file", p.display());
        }
        let mut hasher = Sha256::new();
        let mut fh = std::fs::File::open(p)?;
        let mut buf = vec![0u8; BUF_SIZE];
        loop {
            let n = fh.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        manifest_files.push(ManifestFile {
            name: p
                .file_name()
                .and_then(|s| s.to_str())
                .with_context(|| format!("file name {:?}", p))?
                .to_string(),
            size: meta.len(),
            sha256: hex::encode(hasher.finalize()),
        });
    }
    let manifest = Manifest {
        version: 1,
        task_id: hex::encode(&SecretKey::generate().to_bytes()[..8]),
        files: manifest_files,
    };
    let total: u64 = manifest.files.iter().map(|f| f.size).sum();
    println!("send_task files={} bytes={total}", manifest.files.len());

    let addr = EndpointAddr::from_parts(endpoint_id, addrs);
    let t0 = Instant::now();
    let conn = endpoint.connect(addr, ALPN).await?;
    let t_connected = t0.elapsed();
    println!("connected in {}ms", t_connected.as_millis());

    let (mut send, mut recv) = conn.open_bi().await?;
    let mjson = serde_json::to_vec(&manifest)?;
    send.write_all(&(mjson.len() as u32).to_be_bytes()).await?;
    send.write_all(&mjson).await?;

    // 等待接受/拒绝
    let mut verdict = [0u8; 1];
    recv.read_exact(&mut verdict).await?;
    if verdict[0] != 0x01 {
        bail!("rejected by receiver (code {:#x})", verdict[0]);
    }
    let t_start = Instant::now();

    // 逐文件发送
    for f in &manifest.files {
        let path = files.iter().find(|p| {
            p.file_name().and_then(|s| s.to_str()) == Some(f.name.as_str())
        }).with_context(|| format!("resolve {}", f.name))?;
        let mut fh = std::fs::File::open(path)?;
        let mut buf = vec![0u8; BUF_SIZE];
        let mut sent: u64 = 0;
        loop {
            let n = fh.read(&mut buf)?;
            if n == 0 {
                break;
            }
            send.write_all(&buf[..n]).await?;
            sent += n as u64;
        }
        println!("file_sent name={:?} bytes={sent}", f.name);
    }

    // 等待最终校验结果
    let mut result = [0u8; 1];
    recv.read_exact(&mut result).await?;
    let elapsed = t_start.elapsed().as_secs_f64();
    println!(
        "task_result ok={} bytes={total} seconds={elapsed:.3} throughput_mbps={:.2} connect_ms={}",
        result[0] == 0x01,
        total as f64 / elapsed / (1024.0 * 1024.0),
        t_connected.as_millis(),
    );
    // 打印最终路径（direct/relay 观测）
    let paths = conn.paths();
    println!("final_paths {paths:#?}");
    conn.close(0u32.into(), b"done");
    endpoint.close().await;
    Ok(())
}
