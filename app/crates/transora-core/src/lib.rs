//! Transora 核心 crate。
//!
//! 平台无关的设备身份、连接、传输任务与本地存储。
//! 桌面（Tauri）、Android（V1.2 UniFFI）均复用本 crate。
//! 网络层（iroh 类型）不得外泄出 `connectivity` 模块。

pub mod connectivity;
pub mod error;
pub mod identity;
pub mod paths;
pub mod protocol;
pub mod store;
pub mod transfer;

pub use error::TransoraError;

/// 传输协议 ALPN（协议版本 v1）。
/// 变更协议语义必须递增版本号并写入兼容文档。
pub const TRANSFER_ALPN: &[u8] = b"transora/transfer/1";

/// 当前传输协议版本。
pub const PROTOCOL_VERSION: u32 = 1;
