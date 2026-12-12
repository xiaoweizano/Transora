//! Transora CLI（V1.5 开发者预览）。
//!
//! 安全 UX（11_TECH_SPIKES 要求评估）：
//! - 发送需显式 `--to <device_id>` 与文件清单；`--yes` 才跳过摘要确认（脚本用）；
//! - 接收**默认对每个请求交互确认**（stdin y/N）；`--auto-accept <device_id>` 显式
//!   白名单才可自动接收（且必须与请求方一致）；
//! - 不提供策略旁路；不记录文件名到日志（仅本地库由用户持有）。

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use clap::{Parser, Subcommand};

use iroh::{EndpointAddr, TransportAddr};
use transora_core::connectivity::connect_transfer;
use transora_core::connectivity::discovery;
use transora_core::connectivity::transfer::{
    run_recv_v2, run_send_v2, AcceptPolicy, IncomingContext,
};
use transora_core::identity::DeviceIdentity;
use transora_core::store::transfers;
use transora_core::TRANSFER_V2_ALPN;

#[derive(Parser)]
#[command(
    name = "transora",
    about = "Transora CLI（开发者预览；V2.0 逐渐转正式版）"
)]
struct Cli {
    /// 数据目录（默认 ./transora-data）
    #[arg(long, global = true, default_value = "transora-data")]
    data_dir: PathBuf,
    /// 机器可读输出（JSON；脚本/集成用）
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// 显示本机身份（生成于首次运行）
    Identity,
    /// 监听局域网广播 N 秒并列出设备
    Discover {
        #[arg(long, default_value_t = 10)]
        seconds: u64,
    },
    /// 已知设备（本地库；按收藏/最近联系排序）
    Devices,
    /// 传输历史（默认最近 20 条）
    History {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// 发送文件/文件夹到设备（协议 v2）
    Send {
        /// 目标设备 ID（EndpointId）
        #[arg(long)]
        to: String,
        /// 直连地址 ip:port（与 --relay 二选一或并用）
        #[arg(long)]
        ip: Option<SocketAddr>,
        /// Relay URL（如 http://relay.example.com）
        #[arg(long)]
        relay: Option<String>,
        /// 要发送的文件或文件夹（可多次出现）
        #[arg(long = "file", required = true)]
        files: Vec<PathBuf>,
        /// 跳过发送摘要确认（脚本用途）
        #[arg(long)]
        yes: bool,
    },
    /// 接收会话：监听并处理传输请求（Ctrl-C 退出）
    Recv {
        /// 接收目录
        #[arg(long, default_value = "received")]
        accept_dir: PathBuf,
        /// 监听端口（UDP，iroh QUIC）
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// Relay URL（跨网接收需要）
        #[arg(long)]
        relay: Option<String>,
        /// 自动接收白名单设备 ID（可多次；其余设备仍交互确认）
        #[arg(long = "auto-accept")]
        auto_accept: Vec<String>,
    },
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .init();
    let cli = Cli::parse();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run(cli))
}

async fn run(cli: Cli) -> Result<()> {
    std::fs::create_dir_all(&cli.data_dir)?;
    let identity = match DeviceIdentity::load_from_dir(&cli.data_dir)? {
        Some(id) => id,
        None => {
            let id = DeviceIdentity::generate(format!("transora-cli-{}", std::process::id()));
            id.save_to_dir(&cli.data_dir)?;
            id
        }
    };
    let db_path = cli.data_dir.join("transora.db");
    let db = transora_core::store::open(&db_path)?;

    match cli.cmd {
        Cmd::Identity => {
            if cli.json {
                println!(
                    "{}",
                    serde_json::json!({
                        "device_id": identity.device_id(),
                        "display_name": identity.display_name(),
                        "fingerprint": identity.fingerprint(),
                        "protocol_version": transora_core::PROTOCOL_VERSION,
                    })
                );
            } else {
                println!("device_id:   {}", identity.device_id());
                println!("display:     {}", identity.display_name());
                println!("fingerprint: {}", identity.fingerprint());
            }
            Ok(())
        }
        Cmd::Devices => {
            let list = transora_core::store::devices::list(&db)?;
            if cli.json {
                println!("{}", serde_json::to_string(&list)?);
            } else if list.is_empty() {
                println!("暂无已知设备（发现或配对后出现在这里）");
            } else {
                println!(
                    "{:<40} {:<20} {:<8} {:<4} FAV",
                    "DEVICE_ID", "NAME", "PLATFORM", "TRUST"
                );
                for d in list {
                    println!(
                        "{:<40} {:<20} {:<8} {:<4} {}",
                        d.device_id,
                        d.alias.as_deref().unwrap_or(&d.display_name),
                        d.platform.as_deref().unwrap_or("-"),
                        if d.trusted { "yes" } else { "no" },
                        if d.favorite { "★" } else { "" }
                    );
                }
            }
            Ok(())
        }
        Cmd::History { limit } => {
            let list = transfers::list_recent(&db, limit)?;
            if cli.json {
                println!("{}", serde_json::to_string(&list)?);
            } else if list.is_empty() {
                println!("暂无传输历史");
            } else {
                for item in list {
                    let s = |k: &str| item.get(k).map(|v| v.to_string()).unwrap_or_default();
                    println!(
                        "{}  {:<4}  {:<24}  files={}  {}",
                        s("started_at").trim_matches('"'),
                        s("direction").trim_matches('"'),
                        s("status").trim_matches('"'),
                        s("file_count"),
                        s("remote").trim_matches('"')
                    );
                }
            }
            Ok(())
        }
        Cmd::Discover { seconds } => {
            let sock =
                discovery::open_listen_socket().context("监听发现端口失败（可能已有实例占用）")?;
            if !cli.json {
                println!("监听局域网广播 {seconds} 秒…");
            }
            let deadline = std::time::Instant::now() + Duration::from_secs(seconds);
            while std::time::Instant::now() < deadline {
                if let Some(d) = discovery::poll_announce(&sock, now_ms())? {
                    if d.payload.device_id != identity.device_id().to_string() {
                        if cli.json {
                            println!(
                                "{}",
                                serde_json::json!({
                                    "device_id": d.payload.device_id,
                                    "display_name": d.payload.display_name,
                                    "platform": d.payload.platform,
                                    "source_ip": d.source_ip.to_string(),
                                })
                            );
                        } else {
                            println!(
                                "{}\t{}\t{}\t{}",
                                d.payload.device_id,
                                d.payload.display_name,
                                d.payload.platform,
                                d.source_ip
                            );
                        }
                    }
                } else {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
            Ok(())
        }
        Cmd::Send {
            to,
            ip,
            relay,
            files,
            yes,
        } => {
            let remote: iroh::EndpointId = to.parse().context("设备 ID 非法")?;
            let endpoint = build_endpoint(&identity, relay.as_deref()).await?;
            let mut addrs = Vec::new();
            if let Some(sa) = ip {
                addrs.push(TransportAddr::Ip(sa));
            }
            if let Some(r) = &relay {
                let url: iroh::RelayUrl = r.parse().context("Relay 地址非法")?;
                addrs.push(TransportAddr::Relay(url));
            }
            let addr = EndpointAddr::from_parts(remote, addrs);

            let task_files = transora_core::transfer::expand_send_paths(&files)?;
            let total: u64 = task_files
                .iter()
                .map(|(p, _)| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
                .sum();
            println!(
                "即将发送 {} 个文件（{:.1} MiB）到 {}",
                task_files.len(),
                total as f64 / 1024.0 / 1024.0,
                to
            );
            if !yes {
                print!("确认发送？[y/N] ");
                use std::io::Write;
                std::io::stdout().flush()?;
                let mut line = String::new();
                std::io::stdin().read_line(&mut line)?;
                if !matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
                    println!("已取消");
                    return Ok(());
                }
            }

            let task_id = format!("cli-{}", now_ms());
            {
                let records: Vec<transfers::FileRecord> = task_files
                    .iter()
                    .map(|(p, name)| transfers::FileRecord {
                        name: name.clone(),
                        size: std::fs::metadata(p).map(|m| m.len()).unwrap_or(0),
                        sha256: String::new(),
                        source_path: Some(p.display().to_string()),
                    })
                    .collect();
                let _ = transfers::record_task(&db, &task_id, "send", &to, "远端设备", &records);
            }

            let (conn, version) = connect_transfer(&endpoint, addr)
                .await
                .context("连接失败")?;
            println!("协议: {}", version.as_str());
            let result = match version {
                transora_core::connectivity::TransferVersion::V2 => {
                    run_send_v2(&conn, &task_id, task_files, |p| {
                        println!("  文件完成: {}（{} 字节）", p.file_name, p.file_bytes);
                    })
                    .await
                }
                transora_core::connectivity::TransferVersion::V1 => {
                    transora_core::connectivity::transfer::run_send(
                        &conn,
                        &task_id,
                        task_files,
                        |p| {
                            println!("  文件完成: {}（{} 字节）", p.file_name, p.file_bytes);
                        },
                    )
                    .await
                }
            };
            match result {
                Ok(outcome) => {
                    let _ = transfers::finish_task(
                        &db,
                        &outcome.task_id,
                        outcome.verified,
                        None,
                        &outcome.connection,
                    );
                    println!(
                        "结果: verified={} 连接={}",
                        outcome.verified, outcome.connection
                    );
                }
                Err(e) => {
                    let _ = transfers::finish_task(&db, &task_id, false, Some(&e), "unknown");
                    return Err(anyhow!("发送失败: {e}"));
                }
            }
            endpoint.close().await;
            Ok(())
        }
        Cmd::Recv {
            accept_dir,
            port,
            relay,
            auto_accept,
        } => {
            std::fs::create_dir_all(&accept_dir)?;
            let endpoint = build_endpoint_with_port(&identity, relay.as_deref(), port).await?;
            println!("接收端就绪");
            println!("device_id: {}", identity.device_id());
            if let Some(u) = endpoint.addr().relay_urls().next() {
                println!("relay:     {u}");
            }
            for a in endpoint.addr().ip_addrs() {
                println!("addr:      {a}");
            }
            println!("按 Ctrl-C 退出");
            loop {
                let Some(incoming) = endpoint.accept().await else {
                    break;
                };
                let Ok(accepting) = incoming.accept() else {
                    continue;
                };
                let Ok(conn) = accepting.await else {
                    continue;
                };
                if conn.alpn() != TRANSFER_V2_ALPN {
                    continue;
                }
                let remote = conn.remote_id().to_string();
                let accept_dir = accept_dir.clone();
                let auto = auto_accept.contains(&remote);
                let db = db_path.clone();
                tokio::spawn(async move {
                    let remote_for_ctx = remote.clone();
                    let result = run_recv_v2(&conn, &accept_dir, move |ctx: IncomingContext| {
                        let manifest = ctx.manifest.clone();
                        let conflicts = ctx.conflicts.clone();
                        let resumed: u64 = ctx.resume.iter().map(|r| r.offset).sum();
                        Box::pin(async move {
                            let total: u64 = manifest.files.iter().map(|f| f.size).sum();
                            if auto {
                                println!("自动接收（白名单）：{} 个文件", manifest.files.len());
                                return AcceptPolicy::Accept;
                            }
                            println!(
                                "收到来自 {} 的传输请求：{} 个文件，{:.1} MiB{}",
                                remote_for_ctx,
                                manifest.files.len(),
                                total as f64 / 1024.0 / 1024.0,
                                if resumed > 0 {
                                    format!("（续传已收 {resumed} 字节）")
                                } else {
                                    String::new()
                                }
                            );
                            if !conflicts.is_empty() {
                                println!("将覆盖 {} 个已有文件", conflicts.len());
                            }
                            print!("接受？[y/N] ");
                            use std::io::Write;
                            let _ = std::io::stdout().flush();
                            let mut line = String::new();
                            let _ = std::io::stdin().read_line(&mut line);
                            if matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
                                AcceptPolicy::Accept
                            } else {
                                AcceptPolicy::Reject
                            }
                        })
                    })
                    .await;
                    match result {
                        Ok((outcome, _paths)) => {
                            if let Ok(conn_db) =
                                transora_core::store::open(std::path::Path::new(&db))
                            {
                                let records: Vec<transfers::FileRecord> = outcome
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
                                    &conn_db,
                                    &outcome.task_id,
                                    "recv",
                                    &remote,
                                    "远端设备",
                                    &records,
                                );
                                let _ = transfers::finish_task(
                                    &conn_db,
                                    &outcome.task_id,
                                    outcome.verified,
                                    None,
                                    &outcome.connection,
                                );
                            }
                            println!("接收完成: verified={}", outcome.verified);
                        }
                        Err(e) => eprintln!("接收失败: {e}"),
                    }
                });
            }
            Ok(())
        }
    }
}

async fn build_endpoint(identity: &DeviceIdentity, relay: Option<&str>) -> Result<iroh::Endpoint> {
    build_endpoint_with_port(identity, relay, 0).await
}

async fn build_endpoint_with_port(
    identity: &DeviceIdentity,
    relay: Option<&str>,
    port: u16,
) -> Result<iroh::Endpoint> {
    use iroh::endpoint::presets;
    let mut builder = iroh::Endpoint::builder(presets::Minimal)
        .secret_key(identity.secret_key().clone())
        .alpns(vec![TRANSFER_V2_ALPN.to_vec()]);
    if let Some(r) = relay {
        let url: iroh::RelayUrl = r.parse().context("Relay 地址非法")?;
        builder = builder.relay_mode(iroh::RelayMode::Custom(iroh::RelayMap::from(url)));
    } else {
        builder = builder.relay_mode(iroh::RelayMode::Disabled);
    }
    let _ = port; // PoC：随机端口（固定端口绑定留后续）
    let endpoint = builder.bind().await.context("Endpoint 创建失败")?;
    if relay.is_some() {
        endpoint.online().await;
    }
    Ok(endpoint)
}
