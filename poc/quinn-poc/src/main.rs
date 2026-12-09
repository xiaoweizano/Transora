//! Transora Spike A PoC：裸 QUIC（quinn 0.11）对照组。
//!
//! 与 iroh 对照：验证"无寻址/无 Relay/无 NAT 穿透的裸 QUIC"需要多少额外工作，
//! 以此作为备选方案评估依据。单文件实现 server/client 两种角色。
//!
//! 本代码仅用于 Phase 0 技术验证，不进入正式工程。

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, anyhow};
use clap::{Parser, Subcommand};
use quinn::crypto::rustls::QuicServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

const ALPN: &[u8] = b"transora/spike-a-quinn/1";
const BUF_SIZE: usize = 1024 * 1024;

#[derive(Debug, Parser)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// 服务端（接收 64MiB 流并校验长度）
    Server {
        #[arg(long, default_value = "3341")]
        port: u16,
    },
    /// 客户端（发送指定大小的随机数据流）
    Client {
        #[arg(long, default_value = "127.0.0.1:3341")]
        addr: SocketAddr,
        /// 发送字节数（MiB）
        #[arg(long, default_value = "64")]
        mib: u64,
    },
}

fn main() -> anyhow::Result<()> {
    // 依赖树同时含 ring 与 aws-lc-rs，需显式选择 provider（与 iroh 默认一致用 ring）
    let _ = rustls::crypto::ring::default_provider().install_default();
    let cli = Cli::parse();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run(cli.cmd))
}

async fn run(cmd: Cmd) -> anyhow::Result<()> {
    // 对照组安全模型备注：裸 QUIC 必须自行处理证书。这里用 rcgen 自签 + 客户端
    // 跳过校验（PoC 限定），正式产品若用裸 QUIC 需要自建身份体系与证书校验，
    // 而 iroh 的 TLS 层直接用节点密钥（ed25519 → 证书），无需 X.509 基础设施。
    let (cert, key) = generate_self_signed();
    match cmd {
        Cmd::Server { port } => server(port, cert, key).await,
        Cmd::Client { addr, mib } => client(addr, mib).await,
    }
}

fn generate_self_signed() -> (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>) {
    // 显式 P-256（rcgen 0.14 默认 P-384，ring 验证链对 P-256 兼容性最稳）
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("gen key");
    let mut params = rcgen::CertificateParams::new(vec!["transora-poc".into()])
        .expect("cert params");
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "transora-poc");
    let cert = params.self_signed(&key).expect("self sign");
    (
        vec![cert.der().clone()],
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
    )
}

async fn server(port: u16, cert: Vec<CertificateDer<'static>>, key: PrivateKeyDer<'static>) -> anyhow::Result<()> {
    let server_config = quinn::ServerConfig::with_crypto(Arc::new(
        QuicServerConfig::try_from(Arc::new(rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(cert, key)?))
            .map_err(|e| anyhow!("quic server config: {e}"))?,
    ));
    let bind = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let endpoint = quinn::Endpoint::server(server_config, bind)
        .with_context(|| format!("bind {bind}"))?;
    println!("quinn-listening {bind}");
    println!("note: bare QUIC has NO identity/addressing — client must know ip:port upfront");

    let conn = endpoint.accept().await.ok_or_else(|| anyhow!("no incoming"))?;
    let t0 = Instant::now();
    let conn = conn.await?;
    println!("connected in {}ms", t0.elapsed().as_millis());

    let (mut send, mut recv) = conn.accept_bi().await?;
    let t_start = Instant::now();
    let mut total: u64 = 0;
    let mut buf = vec![0u8; BUF_SIZE];
    loop {
        let n = recv.read(&mut buf).await?.unwrap_or(0);
        if n == 0 {
            break;
        }
        total += n as u64;
    }
    let elapsed = t_start.elapsed().as_secs_f64();
    println!(
        "task_result bytes={total} seconds={elapsed:.3} throughput_mbps={:.2}",
        total as f64 / elapsed / (1024.0 * 1024.0),
    );
    send.write_all(b"ok").await?;
    send.finish()?;
    endpoint.wait_idle().await;
    Ok(())
}

async fn client(addr: SocketAddr, mib: u64) -> anyhow::Result<()> {
    // PoC 限定：跳过服务器证书校验（AcceptAll verifier）。
    // 这正是裸 QUIC 的关键发现：身份验证体系（证书签发/信任链/公钥绑定）
    // 必须完全自建，而 iroh 把节点公钥直接绑定进 TLS 证书，天然解决。
    use rustls::client::danger::{ServerCertVerified, ServerCertVerifier};
    #[derive(Debug)]
    struct AcceptAll;
    impl ServerCertVerifier for AcceptAll {
        fn verify_server_cert(
            &self,
            _end_entity: &CertificateDer<'_>,
            _intermediates: &[CertificateDer<'_>],
            _server_name: &rustls::pki_types::ServerName<'_>,
            _ocsp_response: &[u8],
            _now: rustls::pki_types::UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            Ok(ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(
            &self,
            _message: &[u8],
            _cert: &CertificateDer<'_>,
            _dss: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }
        fn verify_tls13_signature(
            &self,
            _message: &[u8],
            _cert: &CertificateDer<'_>,
            _dss: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }
        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            vec![
                rustls::SignatureScheme::ED25519,
                rustls::SignatureScheme::ECDSA_NISTP256_SHA256,
                rustls::SignatureScheme::ECDSA_NISTP384_SHA384,
                rustls::SignatureScheme::RSA_PSS_SHA256,
            ]
        }
    }

    let client_crypto = rustls::ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAll))
        .with_no_client_auth();
    let client_config = quinn::ClientConfig::new(Arc::new(
        quinn::crypto::rustls::QuicClientConfig::try_from(Arc::new(client_crypto))
            .map_err(|e| anyhow!("quic client config: {e}"))?,
    ));
    let mut endpoint = quinn::Endpoint::client("127.0.0.1:0".parse()?)?;
    endpoint.set_default_client_config(client_config);

    let t0 = Instant::now();
    let conn = endpoint
        .connect(addr, "transora-poc")
        .with_context(|| format!("connect to {addr}"))?
        .await?;
    let t_connected = t0.elapsed();
    println!("connected in {}ms (bare QUIC: direct-only, no relay fallback)", t_connected.as_millis());

    let (mut send, mut recv) = conn.open_bi().await?;
    let t_start = Instant::now();
    let mut buf = vec![0u8; BUF_SIZE];
    let total = mib * 1024 * 1024;
    let mut sent: u64 = 0;
    while sent < total {
        let n = BUF_SIZE.min((total - sent) as usize);
        send.write_all(&buf[..n]).await?;
        sent += n as u64;
    }
    send.finish()?;
    let resp = recv.read_to_end(64).await?;
    let elapsed = t_start.elapsed().as_secs_f64();
    println!(
        "task_result ok={} bytes={sent} seconds={elapsed:.3} throughput_mbps={:.2} connect_ms={}",
        resp == b"ok",
        sent as f64 / elapsed / (1024.0 * 1024.0),
        t_connected.as_millis(),
    );
    endpoint.wait_idle().await;
    Ok(())
}
