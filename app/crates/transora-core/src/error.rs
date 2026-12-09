//! 统一错误类型。
//!
//! 约束（CLAUDE.md）：Rust 代码明确错误边界，避免 panic 处理用户输入或网络数据。
//! 本 crate 对用户输入与网络数据一律返回错误，不使用 unwrap/panic。

use thiserror::Error;

#[derive(Debug, Error)]
pub enum TransoraError {
    /// 远端 manifest 中出现不安全的文件名/路径（穿越、绝对路径、非法字符等）
    #[error("不安全的文件路径: {0}")]
    UnsafePath(String),

    /// 远端 manifest 超出本地限制（文件数、单文件大小、总大小）
    #[error("manifest 超出限制: {0}")]
    ManifestLimit(String),

    /// 完整性校验失败
    #[error("完整性校验失败: 期望 {expected}，实际 {actual}")]
    IntegrityMismatch {
        expected: String,
        actual: String,
    },

    /// 本地文件系统错误
    #[error("文件系统错误: {0}")]
    Io(#[from] std::io::Error),

    /// 本地数据库错误
    #[error("数据库错误: {0}")]
    Db(#[from] rusqlite::Error),

    /// 协议错误（版本不匹配、消息损坏、未知消息类型）
    #[error("协议错误: {0}")]
    Protocol(String),

    /// 连接错误（建连失败、连接中断）
    #[error("连接错误: {0}")]
    Connection(String),

    /// 对端拒绝（含原因码，供 UI 展示"可执行的错误提示"）
    #[error("对端拒绝: {reason}")]
    Rejected { reason: String },

    /// 配置错误
    #[error("配置错误: {0}")]
    Config(String),

    /// 传输已取消
    #[error("传输已取消")]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, TransoraError>;
