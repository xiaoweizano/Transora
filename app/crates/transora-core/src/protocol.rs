//! 传输协议定义（协议版本见 `PROTOCOL_VERSION`）。
//!
//! 消息流（与 04_NETWORKING_AND_PROTOCOL.md 设计对应）：
//! ```text
//! sender                          receiver
//! ------                          --------
//! Manifest ───────────────────────►（校验文件名/大小/数量）
//!                                 ◄─────── Ack(accept|reject)
//! [Chunk...][FileDone] x N ───────►（流式落盘 .part + SHA-256）
//!                                 ◄─────── TaskResult(verified|failed)
//! ```
//!
//! 所有消息以 4 字节大端长度前缀（本消息体字节数）+ JSON 编码。
//! 文件字节流为裸字节（不在 JSON 内），由 `FileDone` 事件分界。
//!
//! 拒绝与失败必须携带原因码，供 UI 生成"可执行的错误提示"。

use serde::{Deserialize, Serialize};

use crate::error::{Result, TransoraError};

/// 单个文件的描述。`name` 是不可信输入，接收端必须经 `paths::validate_relative_name`。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ManifestFile {
    /// 相对名（可含 `/` 子目录），禁止绝对路径与穿越
    pub name: String,
    /// 文件字节数
    pub size: u64,
    /// SHA-256 hex
    pub sha256: String,
}

/// 续传进度条目（接收端 → 发送端）。
///
/// offset 以接收端本地 `.part` 文件的实际大小为准（接收端自己测量，
/// 不信任发送端声称的进度）；发送端据此 seek 续传。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ResumeFile {
    pub name: String,
    pub offset: u64,
}

/// 协议消息。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "t", content = "v")]
pub enum ProtocolMessage {
    /// 发送端 → 接收端：传输清单（重试用同一 task_id 触发续传）
    Manifest {
        protocol_version: u32,
        task_id: String,
        files: Vec<ManifestFile>,
    },
    /// 接收端 → 发送端：接受/拒绝（accept 时携带各文件续传 offset）
    Ack {
        accept: bool,
        reason: Option<String>,
        #[serde(default)]
        resume: Vec<ResumeFile>,
    },
    /// 发送端 → 接收端：单个文件字节流结束（分界事件）
    FileDone { name: String },
    /// 接收端 → 发送端：任务结果（校验通过才允许 UI 标记成功）
    TaskResult {
        verified: bool,
        reason: Option<String>,
    },
}

/// manifest 数量/大小限制（V1.0 默认值，可由本地配置覆盖）。
pub const MAX_FILES_PER_TASK: usize = 1024;
pub const MAX_SINGLE_FILE_BYTES: u64 = 256 * 1024 * 1024 * 1024; // 256 GiB
pub const MAX_MANIFEST_BYTES: usize = 1 << 20; // 1 MiB

/// 编码消息：长度前缀 + JSON。
pub fn encode(msg: &ProtocolMessage) -> Result<Vec<u8>> {
    let body = serde_json::to_vec(msg).map_err(|e| TransoraError::Protocol(e.to_string()))?;
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// 解码消息（含长度前缀检查与上限）。
pub fn decode(buf: &[u8]) -> Result<ProtocolMessage> {
    if buf.len() > MAX_MANIFEST_BYTES {
        return Err(TransoraError::Protocol("消息超长".into()));
    }
    serde_json::from_slice(buf).map_err(|e| TransoraError::Protocol(format!("消息解析失败: {e}")))
}

/// 接收端校验 manifest 的公共逻辑（供 accept 前调用）。
pub fn validate_manifest(
    protocol_version: u32,
    files: &[ManifestFile],
    max_files: usize,
    max_single_file: u64,
) -> Result<()> {
    if protocol_version != crate::PROTOCOL_VERSION {
        return Err(TransoraError::Protocol(format!(
            "协议版本不匹配: 期望 {}, 收到 {}",
            crate::PROTOCOL_VERSION,
            protocol_version
        )));
    }
    if files.is_empty() {
        return Err(TransoraError::ManifestLimit("manifest 为空".into()));
    }
    if files.len() > max_files {
        return Err(TransoraError::ManifestLimit(format!(
            "文件数超限: {} > {}",
            files.len(),
            max_files
        )));
    }
    for f in files {
        crate::paths::validate_relative_name(&f.name)?;
        if f.size > max_single_file {
            return Err(TransoraError::ManifestLimit(format!(
                "单文件超限: {} ({})",
                f.name, f.size
            )));
        }
        if hex::decode(&f.sha256)
            .map_err(|_| TransoraError::Protocol("SHA-256 编码非法".into()))?
            .len()
            != 32
        {
            return Err(TransoraError::Protocol(format!(
                "SHA-256 长度非法: {}",
                f.sha256
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(name: &str) -> ManifestFile {
        ManifestFile {
            name: name.into(),
            size: 10,
            sha256: hex::encode([0u8; 32]),
        }
    }

    #[test]
    fn encode_decode_roundtrip() {
        let msg = ProtocolMessage::Manifest {
            protocol_version: 1,
            task_id: "t1".into(),
            files: vec![sample("a.txt"), sample("d/b.bin")],
        };
        let bytes = encode(&msg).unwrap();
        let back = decode(&bytes[4..]).unwrap();
        assert_eq!(msg, back);
        // 长度前缀正确
        let body_len = u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize;
        assert_eq!(body_len, bytes.len() - 4);
    }

    #[test]
    fn validate_manifest_rejects_bad_version() {
        assert!(validate_manifest(2, &[sample("a")], 10, 100).is_err());
        assert!(validate_manifest(1, &[sample("a")], 10, 100).is_ok());
    }

    #[test]
    fn validate_manifest_rejects_bad_name_and_hash() {
        assert!(validate_manifest(1, &[sample("../a")], 10, 100).is_err());
        let mut bad = sample("a");
        bad.sha256 = "zz".into();
        assert!(validate_manifest(1, &[bad], 10, 100).is_err());
        let mut bad2 = sample("a");
        bad2.sha256 = hex::encode([0u8; 31]);
        assert!(validate_manifest(1, &[bad2], 10, 100).is_err());
    }

    #[test]
    fn validate_manifest_rejects_limits() {
        assert!(validate_manifest(1, &[], 10, 100).is_err());
        let many: Vec<_> = (0..11).map(|i| sample(&format!("f{i}"))).collect();
        assert!(validate_manifest(1, &many, 10, 100).is_err());
        let mut big = sample("a");
        big.size = 101;
        assert!(validate_manifest(1, &[big], 10, 100).is_err());
    }
}
