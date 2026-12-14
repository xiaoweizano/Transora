//! Transora 核心 crate。
//!
//! 平台无关的设备身份、连接、传输任务与本地存储。
//! 桌面（Tauri）、Android（V1.2 UniFFI）均复用本 crate。
//! 网络层（iroh 类型）不得外泄出 `connectivity` 模块。

pub mod audit;
pub mod connectivity;
pub mod error;
pub mod identity;
pub mod paths;
pub mod policy;
pub mod protocol;
pub mod store;
pub mod transfer;

pub use error::TransoraError;

/// 传输协议 ALPN（协议版本 v1）。
/// 变更协议语义必须递增版本号并写入兼容文档。
pub const TRANSFER_ALPN: &[u8] = b"transora/transfer/1";

/// 传输协议 ALPN v2：任务级多流并发（每文件一条 bi 流）。
/// 与 v1 并存：设备间传输优先 v2；浏览器会话保持 v1。
pub const TRANSFER_V2_ALPN: &[u8] = b"transora/transfer/2";

/// 当前传输协议版本。
pub const PROTOCOL_VERSION: u32 = 1;
