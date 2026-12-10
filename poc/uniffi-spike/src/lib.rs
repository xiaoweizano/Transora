//! V1.2 Spike C：UniFFI 绑定验证。
//!
//! 目标（11_TECH_SPIKES.md Spike C）：
//! 1. transora-core 的核心能力（身份/路径安全/协议校验）能否经 UniFFI
//!    暴露给 Kotlin（Android 端复用路线）；
//! 2. 生成的 Kotlin 绑定是否包含完整 API（构造/方法/错误）。
//!
//! 本 crate 仅用于验证，不进入正式工程。
//! 生成绑定：cargo run --bin uniffi-bindgen -- generate --library <dll> --language kotlin --out-dir bindings

uniffi::setup_scaffolding!();

use std::sync::Arc;

use transora_core::error::TransoraError;
use transora_core::identity::DeviceIdentity;
use transora_core::protocol::{ManifestFile, ProtocolMessage};

/// FFI 错误（Kotlin 侧为 sealed exception）。
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum FfiError {
    #[error("不安全路径: {reason}")]
    UnsafePath { reason: String },
    #[error("协议错误: {reason}")]
    Protocol { reason: String },
}

impl From<TransoraError> for FfiError {
    fn from(e: TransoraError) -> Self {
        match e {
            TransoraError::UnsafePath(r) | TransoraError::ManifestLimit(r) => {
                FfiError::UnsafePath { reason: r }
            }
            other => FfiError::Protocol {
                reason: other.user_message(),
            },
        }
    }
}

/// 设备身份（Android 端生成/加载同一 Ed25519 体系）。
#[derive(uniffi::Object)]
pub struct FfiIdentity {
    inner: DeviceIdentity,
}

#[uniffi::export]
impl FfiIdentity {
    /// 生成新身份。
    #[uniffi::constructor]
    pub fn generate(display_name: String) -> Arc<Self> {
        Arc::new(Self {
            inner: DeviceIdentity::generate(display_name),
        })
    }

    /// 设备 ID（EndpointId，z-base-32）。
    pub fn device_id(&self) -> String {
        self.inner.device_id().to_string()
    }

    /// 公钥指纹（分组展示）。
    pub fn fingerprint(&self) -> String {
        self.inner.fingerprint()
    }

    pub fn display_name(&self) -> String {
        self.inner.display_name().to_string()
    }
}

/// 路径安全校验（接收端 Kotlin 层无法信任自身输入；复用 Rust 实现保证两端一致）。
#[uniffi::export]
pub fn validate_relative_name(name: String) -> Result<(), FfiError> {
    transora_core::paths::validate_relative_name(&name).map_err(FfiError::from)
}

/// 协议编码验证：构造 Manifest 消息并编码（验证协议类型可跨 FFI 使用）。
#[uniffi::export]
pub fn encode_manifest(
    task_id: String,
    files: Vec<FfiManifestFile>,
) -> Result<Vec<u8>, FfiError> {
    let msg = ProtocolMessage::Manifest {
        protocol_version: transora_core::PROTOCOL_VERSION,
        task_id,
        files: files
            .into_iter()
            .map(|f| ManifestFile {
                name: f.name,
                size: f.size,
                sha256: f.sha256,
            })
            .collect(),
    };
    transora_core::protocol::encode(&msg).map_err(FfiError::from)
}

/// 传输清单文件（FFI 字典）。
#[derive(uniffi::Record)]
pub struct FfiManifestFile {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

#[uniffi::export]
pub fn protocol_version() -> u32 {
    transora_core::PROTOCOL_VERSION
}

