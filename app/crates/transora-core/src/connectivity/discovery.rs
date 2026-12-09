//! 局域网设备发现：UDP 广播 + 消息签名验证。
//!
//! 安全约束（04 协议 / 05 安全）：
//! - 仅交换最小必要信息（设备名、平台），不广播文件名/内容；
//! - 广播消息必须经过签名验证，不可把广播消息视为可信身份 ——
//!   设备 ID 即公钥，签名只能由持有对应私钥的设备产生；
//! - 时间窗校验防重放；未配对设备仅标记为"已发现"，不授予任何权限。

use std::net::UdpSocket;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{Result, TransoraError};
use crate::identity::DeviceIdentity;
use iroh::Signature;

/// 发现端口（UDP 广播）。
pub const DISCOVERY_PORT: u16 = 45565;
/// 协议魔数 + 版本：变更发现消息格式时递增尾版本号。
pub const MAGIC: &[u8; 8] = b"TRSORA01";
/// 签名覆盖范围之外的时间容差（毫秒）。
pub const TIMESTAMP_TOLERANCE_MS: u64 = 30_000;
/// 广播间隔。
pub const ANNOUNCE_INTERVAL: Duration = Duration::from_secs(5);
/// 单条消息上限（防止畸形包占内存）。
pub const MAX_PACKET_SIZE: usize = 1024;

/// 广播载荷（签名对象，wire 上为 JSON）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AnnouncePayload {
    /// 设备 ID（EndpointId，z-base-32）
    pub device_id: String,
    /// 设备显示名
    pub display_name: String,
    /// 平台标识（windows/macos/linux/android/browser）
    pub platform: String,
    /// 发送时间（Unix 毫秒），防重放
    pub ts_millis: u64,
    /// 本机 iroh Endpoint 的直连地址（端口必需；IP 可为 0.0.0.0 占位，
    /// 接收方以 UDP 包源 IP 替换 —— 广播源 IP 是真实网卡地址）
    pub quic_port: u16,
}

/// 验证通过的发现结果（可信）。
#[derive(Debug, Clone, PartialEq)]
pub struct DiscoveredDevice {
    pub payload: AnnouncePayload,
    /// 广播来源 IP（从 UDP 源地址取，用于直连提示；连接仍走 iroh 寻址）
    pub source_ip: std::net::IpAddr,
}

/// 构造广播包：`MAGIC | payload_len(u32 BE) | payload_json | signature(64B)`。
///
/// 签名覆盖 `MAGIC + payload`，验证方按同序拼接待签字节。
pub fn build_announce(
    identity: &DeviceIdentity,
    platform: &str,
    quic_port: u16,
) -> Result<Vec<u8>> {
    let payload = AnnouncePayload {
        device_id: identity.device_id().to_string(),
        display_name: identity.display_name().to_string(),
        platform: platform.to_string(),
        ts_millis: now_millis(),
        quic_port,
    };
    let payload_bytes = serde_json::to_vec(&payload)
        .map_err(|e| TransoraError::Protocol(format!("发现消息序列化失败: {e}")))?;
    // wire: MAGIC | payload_len(u32 BE) | payload_json | signature
    // 签名覆盖 MAGIC + payload_len + payload
    let mut signed = Vec::with_capacity(MAGIC.len() + 4 + payload_bytes.len());
    signed.extend_from_slice(MAGIC);
    signed.extend_from_slice(&(payload_bytes.len() as u32).to_be_bytes());
    signed.extend_from_slice(&payload_bytes);
    let sig = identity.secret_key().sign(&signed);
    let mut packet = signed;
    packet.extend_from_slice(&sig.to_bytes());
    Ok(packet)
}

/// 解析并验证广播包。验证失败（魔数/签名/时间窗）返回错误。
pub fn parse_announce(packet: &[u8], now: u64) -> Result<DiscoveredDevice> {
    if packet.len() > MAX_PACKET_SIZE {
        return Err(TransoraError::Protocol("发现消息超长".into()));
    }
    if packet.len() < MAGIC.len() + 4 + 2 + 64 {
        return Err(TransoraError::Protocol("发现消息过短".into()));
    }
    if &packet[..8] != MAGIC {
        return Err(TransoraError::Protocol("发现消息魔数不符".into()));
    }
    let payload_len = u32::from_be_bytes(
        packet[8..12]
            .try_into()
            .map_err(|_| TransoraError::Protocol("发现消息损坏".into()))?,
    ) as usize;
    let signed_end = MAGIC.len() + 4 + payload_len;
    let packet_end = signed_end + 64;
    if packet.len() != packet_end {
        return Err(TransoraError::Protocol(format!(
            "发现消息长度不符: 期望 {packet_end}, 实际 {}",
            packet.len()
        )));
    }
    let signed = &packet[..signed_end];
    let payload: AnnouncePayload = serde_json::from_slice(&packet[12..signed_end])
        .map_err(|e| TransoraError::Protocol(format!("发现消息解析失败: {e}")))?;
    let sig_bytes: [u8; 64] = packet[signed_end..packet_end]
        .try_into()
        .map_err(|_| TransoraError::Protocol("发现消息签名损坏".into()))?;
    let sig = Signature::from_bytes(&sig_bytes);

    // 验签：device_id 即公钥，伪造广播需要对应私钥
    let endpoint_id: iroh::EndpointId = payload
        .device_id
        .parse()
        .map_err(|_| TransoraError::Protocol("发现消息设备 ID 非法".into()))?;
    endpoint_id
        .verify(signed, &sig)
        .map_err(|_| TransoraError::Protocol("发现消息签名验证失败".into()))?;

    // 防重放：时间窗之外丢弃
    let drift = now.abs_diff(payload.ts_millis);
    if drift > TIMESTAMP_TOLERANCE_MS {
        return Err(TransoraError::Protocol("发现消息时间窗校验失败".into()));
    }
    Ok(DiscoveredDevice {
        payload,
        source_ip: std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED), // 由监听器填充
    })
}

/// 广播套接字：SO_BROADCAST，绑定任意端口。
pub fn open_broadcast_socket() -> Result<UdpSocket> {
    let sock = UdpSocket::bind((std::net::Ipv4Addr::UNSPECIFIED, 0))?;
    sock.set_broadcast(true)?;
    Ok(sock)
}

/// 监听套接字：绑定发现端口，供接收广播。
///
/// 设置 SO_REUSEADDR：同机多实例（测试/便携场景）都能绑定并接收广播
/// （Windows 将广播包投递给所有绑定者）。
pub fn open_listen_socket() -> Result<UdpSocket> {
    let sock = socket2::Socket::new(
        socket2::Domain::IPV4,
        socket2::Type::DGRAM,
        Some(socket2::Protocol::UDP),
    )?;
    sock.set_reuse_address(true)?;
    sock.bind(
        &std::net::SocketAddr::from((std::net::Ipv4Addr::UNSPECIFIED, DISCOVERY_PORT)).into(),
    )?;
    sock.set_read_timeout(Some(Duration::from_secs(1)))?;
    Ok(sock.into())
}

/// 发送一条广播到全网（255.255.255.255）。
pub fn send_broadcast(sock: &UdpSocket, packet: &[u8]) -> Result<()> {
    sock.send_to(packet, (std::net::Ipv4Addr::BROADCAST, DISCOVERY_PORT))?;
    Ok(())
}

/// 非阻塞轮询一次广播（超时返回 None），供调用方在自身事件循环中复用。
pub fn poll_announce(sock: &UdpSocket, now: u64) -> Result<Option<DiscoveredDevice>> {
    let mut buf = vec![0u8; MAX_PACKET_SIZE];
    let (n, src) = match sock.recv_from(&mut buf) {
        Ok(x) => x,
        Err(e)
            if e.kind() == std::io::ErrorKind::WouldBlock
                || e.kind() == std::io::ErrorKind::TimedOut =>
        {
            return Ok(None);
        }
        Err(e) => return Err(TransoraError::Io(e)),
    };
    match parse_announce(&buf[..n], now) {
        Ok(mut d) => {
            d.source_ip = src.ip();
            Ok(Some(d))
        }
        // 无效广播静默丢弃（外部网络中可能存在其他广播流量），只记录调试日志
        Err(e) => {
            tracing::debug!(error = %e, "丢弃无效发现广播");
            Ok(None)
        }
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(name: &str) -> DeviceIdentity {
        DeviceIdentity::generate(name)
    }

    #[test]
    fn announce_roundtrip_and_verify() {
        let id = identity("发现测试机");
        let packet = build_announce(&id, "windows", 45000).unwrap();
        let now = now_millis();
        let d = parse_announce(&packet, now).unwrap();
        assert_eq!(d.payload.device_id, id.device_id().to_string());
        assert_eq!(d.payload.display_name, "发现测试机");
        assert_eq!(d.payload.platform, "windows");
    }

    #[test]
    fn tampered_payload_fails_signature() {
        let id = identity("签名测试机");
        let mut packet = build_announce(&id, "windows", 45000).unwrap();
        // 篡改设备名（payload 内第一个字符串字段附近字节）
        let mid = MAGIC.len() + 4 + 10;
        packet[mid] ^= 0xFF;
        assert!(parse_announce(&packet, now_millis()).is_err());
    }

    #[test]
    fn foreign_signer_fails() {
        // 用 A 构造包但声称是 B —— 验签必须失败（伪造身份防护）
        let a = identity("真实设备");
        let b = identity("被冒充设备");
        let packet = build_announce(&a, "windows", 45000).unwrap();
        // 把 payload 里的 device_id 替换为 B 并重算长度（签名仍是 A 的）
        let fake = AnnouncePayload {
            device_id: b.device_id().to_string(),
            display_name: "被冒充设备".into(),
            platform: "windows".into(),
            quic_port: 45000,
            ts_millis: now_millis(),
        };
        let payload_bytes = serde_json::to_vec(&fake).unwrap();
        let mut signed = Vec::new();
        signed.extend_from_slice(MAGIC);
        signed.extend_from_slice(&payload_bytes);
        // 保留 A 的签名（A 签的是含自己 device_id 的 payload，对 B 的 payload 必然验签失败）
        let sig = packet[packet.len() - 64..].to_vec();
        let mut packet2 = signed;
        packet2.extend_from_slice(&sig);
        assert!(parse_announce(&packet2, now_millis()).is_err());
    }

    #[test]
    fn stale_timestamp_rejected() {
        let id = identity("重放测试机");
        let packet = build_announce(&id, "windows", 45000).unwrap();
        let future = now_millis() + TIMESTAMP_TOLERANCE_MS * 2;
        assert!(parse_announce(&packet, future).is_err());
        let past = now_millis() - TIMESTAMP_TOLERANCE_MS * 2;
        assert!(parse_announce(&packet, past).is_err());
    }

    #[test]
    fn wrong_magic_rejected() {
        let id = identity("魔数测试机");
        let mut packet = build_announce(&id, "windows", 45000).unwrap();
        packet[3] ^= 0xFF;
        assert!(parse_announce(&packet, now_millis()).is_err());
    }
}
