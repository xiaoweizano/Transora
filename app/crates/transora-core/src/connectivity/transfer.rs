//! 传输会话：iroh 连接上的发送/接收协议执行。
//!
//! 协议流（protocol.rs 定义）在此层落地：
//! 发送端 open_bi → Manifest → 等 Ack → 文件字节流 ×N → 等 TaskResult。
//! 接收端 accept_bi → 读 Manifest → 校验 → Ack → 收流落盘 → TaskResult。
//!
//! 接收确认由调用方注入（`AcceptDecision` 回调），UI 弹窗/自动接收策略都
//! 实现为回调，core 不关心交互形态。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::error::{Result, TransoraError};
use crate::protocol::{
    self, ManifestFile, ProtocolMessage, MAX_FILES_PER_TASK, MAX_SINGLE_FILE_BYTES,
};
use crate::transfer::TransferManifest;

/// 传输会话进度（按文件粒度；字节级进度由 UI 以文件大小推算）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct SessionProgress {
    pub task_id: String,
    pub file_index: usize,
    pub file_name: String,
    pub file_bytes: u64,
    pub total_files: usize,
    pub total_bytes: u64,
    pub done_bytes: u64,
    /// 本次跳过（续传）的字节数
    pub resumed: u64,
}

/// 发送任务结果。
#[derive(Debug, Clone, serde::Serialize)]
pub struct TaskOutcome {
    pub task_id: String,
    pub verified: bool,
    pub reason: Option<String>,
    /// 实际连接路径：`lan_direct` / `p2p_direct` / `relay` / `unknown`
    pub connection: String,
    /// 任务文件清单（供调用方入库）
    pub files: Vec<ManifestFile>,
}

/// 判定连接的当前选中路径类型（产品语义）：
/// - 直连 + 私有/链路本地地址 → `lan_direct`（局域网）
/// - 直连 + 公网地址 → `p2p_direct`（互联网 P2P）
/// - 经中继 → `relay`；无法判定 → `unknown`
pub fn connection_kind(conn: &iroh::endpoint::Connection) -> String {
    let paths = conn.paths();
    let Some(selected) = paths.iter().find(|p| p.is_selected()) else {
        return "unknown".into();
    };
    if selected.is_relay() {
        return "relay".into();
    }
    if let iroh::TransportAddr::Ip(addr) = selected.remote_addr() {
        let ip = addr.ip();
        let private = match ip {
            std::net::IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
            std::net::IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local(),
        };
        return if private { "lan_direct" } else { "p2p_direct" }.into();
    }
    "unknown".into()
}

/// 接收决策上下文（传给 UI/策略层）。
#[derive(Debug, Clone)]
pub struct IncomingContext {
    pub manifest: Arc<TransferManifest>,
    /// 各文件续传 offset（`.part` 实际大小）
    pub resume: Vec<protocol::ResumeFile>,
    /// 将被覆盖的已有文件名（用户必须明确确认覆盖）
    pub conflicts: Vec<String>,
}

/// 用户对接收请求的决定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcceptPolicy {
    /// 接受（冲突文件按原覆盖语义写入）
    Accept,
    /// 接受，冲突文件自动重命名（`name (1).ext`）
    RenameNew,
    /// 拒绝
    Reject,
}

/// 简易 boxed future（避免引入 futures 依赖）。
pub mod futures_util_boxed {
    use std::future::Future;
    use std::pin::Pin;

    use super::AcceptPolicy;

    pub type PolicyFuture = Pin<Box<dyn Future<Output = AcceptPolicy> + Send>>;
}

/// 发送端：执行一次传输任务（已建立的 iroh 连接）。
pub async fn run_send(
    conn: &iroh::endpoint::Connection,
    task_id: &str,
    files: Vec<(PathBuf, String)>,
    mut on_progress: impl FnMut(SessionProgress) + Send,
) -> Result<TaskOutcome> {
    let manifest = crate::transfer::Sender::build_manifest(task_id, &files)?;
    let total_bytes: u64 = manifest.files.iter().map(|f| f.size).sum();

    let (mut send, mut recv) = conn
        .open_bi()
        .await
        .map_err(|e| TransoraError::Connection(format!("打开流失败: {e}")))?;
    send_msg(&mut send, &ProtocolMessage::from_manifest(&manifest)).await?;

    // 等待接收方决定（含续传进度）
    let ack = read_msg(&mut recv).await?;
    let resume_map: HashMap<String, u64> = match &ack {
        ProtocolMessage::Ack {
            accept: true,
            resume,
            ..
        } => resume
            .iter()
            .filter(|r| r.offset > 0)
            .map(|r| (r.name.clone(), r.offset))
            .collect(),
        ProtocolMessage::Ack {
            accept: false,
            reason,
            ..
        } => {
            return Err(TransoraError::Rejected {
                reason: reason.clone().unwrap_or_else(|| "接收方拒绝".into()),
            });
        }
        other => return Err(TransoraError::Protocol(format!("期待 Ack, 收到 {other:?}"))),
    };

    // 记录实际连接路径（在传输开始时采样）
    let connection = connection_kind(conn);

    // 逐文件发送（有续传 offset 的文件 seek 跳过已收部分）
    let mut done_bytes: u64 = 0;
    for (i, (path, rel_name)) in files.iter().enumerate() {
        let meta = &manifest.files[i];
        let skip = resume_map
            .get(rel_name)
            .copied()
            .filter(|off| *off > 0 && *off < meta.size)
            .unwrap_or(0);
        use tokio::io::AsyncSeekExt;
        let mut fh = tokio::fs::File::open(path)
            .await
            .map_err(TransoraError::Io)?;
        if skip > 0 {
            fh.seek(std::io::SeekFrom::Start(skip))
                .await
                .map_err(TransoraError::Io)?;
        }
        let mut buf = vec![0u8; crate::transfer::RECV_BUF_SIZE];
        loop {
            let n = tokio::io::AsyncReadExt::read(&mut fh, &mut buf)
                .await
                .map_err(TransoraError::Io)?;
            if n == 0 {
                break;
            }
            send.write_all(&buf[..n])
                .await
                .map_err(|e| TransoraError::Connection(format!("发送数据失败: {e}")))?;
        }
        send_msg(
            &mut send,
            &ProtocolMessage::FileDone {
                name: rel_name.clone(),
            },
        )
        .await?;
        done_bytes += meta.size - skip;
        on_progress(SessionProgress {
            task_id: task_id.to_string(),
            file_index: i,
            file_name: rel_name.clone(),
            file_bytes: meta.size,
            total_files: manifest.files.len(),
            total_bytes,
            done_bytes,
            resumed: skip,
        });
    }

    // 等待最终校验结果
    let result = read_msg(&mut recv).await?;
    match result {
        ProtocolMessage::TaskResult { verified, reason } => Ok(TaskOutcome {
            task_id: task_id.to_string(),
            verified,
            reason,
            connection,
            files: manifest.files.clone(),
        }),
        other => Err(TransoraError::Protocol(format!(
            "期待 TaskResult, 收到 {other:?}"
        ))),
    }
}

/// 接收端：处理一次入站传输（已建立的 iroh 连接 + 已 accept_bi 的流）。
///
/// 返回任务结果（verified 与否），同时把已接收文件清单返回给调用方入库。
/// 重试同一 task_id 时自动续传：以接收目录内 `.part` 文件的实际大小为进度，
/// Ack 携带 offset，发送端 seek 续传；接收端把已收字节重新喂入哈希保证全文件校验。
pub async fn run_recv(
    conn: &iroh::endpoint::Connection,
    base_dir: &std::path::Path,
    decide: impl FnOnce(IncomingContext) -> futures_util_boxed::PolicyFuture,
) -> Result<(TaskOutcome, Vec<String>)> {
    let (mut send, mut recv) = conn
        .accept_bi()
        .await
        .map_err(|e| TransoraError::Connection(format!("接受流失败: {e}")))?;
    let connection = connection_kind(conn);
    run_recv_stream(&mut send, &mut recv, base_dir, decide, &connection).await
}

/// 流级接收（浏览器会话在同一连接上复用；协议语义完全一致）。
pub async fn run_recv_stream(
    send: &mut iroh::endpoint::SendStream,
    recv: &mut iroh::endpoint::RecvStream,
    base_dir: &std::path::Path,
    decide: impl FnOnce(IncomingContext) -> futures_util_boxed::PolicyFuture,
    connection: &str,
) -> Result<(TaskOutcome, Vec<String>)> {
    // 读 manifest（限定大小，防畸形包）
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf)
        .await
        .map_err(|e| TransoraError::Connection(format!("读取 manifest 失败: {e}")))?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > protocol::MAX_MANIFEST_BYTES {
        return Err(TransoraError::Protocol("manifest 超长".into()));
    }
    let mut buf = vec![0u8; len];
    recv.read_exact(&mut buf)
        .await
        .map_err(|e| TransoraError::Connection(format!("读取 manifest 失败: {e}")))?;
    let msg = protocol::decode(&buf)?;
    let ProtocolMessage::Manifest {
        protocol_version,
        task_id,
        files,
    } = msg
    else {
        return Err(TransoraError::Protocol("首个消息必须是 Manifest".into()));
    };

    // 校验：版本/数量/大小/文件名安全
    if let Err(e) = protocol::validate_manifest(
        protocol_version,
        &files,
        MAX_FILES_PER_TASK,
        MAX_SINGLE_FILE_BYTES,
    ) {
        send_msg(
            &mut *send,
            &ProtocolMessage::Ack {
                accept: false,
                reason: Some(e.to_string()),
                resume: Vec::new(),
            },
        )
        .await?;
        let _ = send.finish();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        return Err(e);
    }
    let manifest = Arc::new(TransferManifest {
        protocol_version,
        task_id,
        files: files.clone(),
    });

    // 续传探测：每个文件的 .part 实际大小（损坏的超大 .part 视为 0 重收）
    let resume: Vec<protocol::ResumeFile> = files
        .iter()
        .filter_map(|f| {
            let part = part_path(base_dir, &f.name);
            let size = std::fs::metadata(&part).ok()?.len();
            (size > 0 && size < f.size).then(|| protocol::ResumeFile {
                name: f.name.clone(),
                offset: size,
            })
        })
        .collect();
    let resume_map: HashMap<String, u64> =
        resume.iter().map(|r| (r.name.clone(), r.offset)).collect();

    // 冲突探测：目标文件已存在（排除 .part），覆盖前必须明确确认（02 需求）
    let conflicts: Vec<String> = files
        .iter()
        .filter(|f| {
            crate::paths::safe_target_path(base_dir, &f.name)
                .map(|p| p.exists())
                .unwrap_or(false)
        })
        .map(|f| f.name.clone())
        .collect();

    // 磁盘空间预检：需求 = 总大小 - 续传已收部分
    let need: u64 = files
        .iter()
        .map(|f| {
            f.size
                .saturating_sub(resume_map.get(&f.name).copied().unwrap_or(0))
        })
        .sum();
    if let Err(e) = crate::transfer::check_disk_space(base_dir, need) {
        send_msg(
            &mut *send,
            &ProtocolMessage::Ack {
                accept: false,
                reason: Some(e.to_string()),
                resume: Vec::new(),
            },
        )
        .await?;
        let _ = send.finish();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        return Err(e);
    }

    // 接收决策（UI 弹窗 / 策略）
    let policy = decide(IncomingContext {
        manifest: manifest.clone(),
        resume: resume.clone(),
        conflicts,
    })
    .await;
    let policy = match policy {
        AcceptPolicy::Accept => None,
        AcceptPolicy::RenameNew => Some(true),
        AcceptPolicy::Reject => {
            send_msg(
                send,
                &ProtocolMessage::Ack {
                    accept: false,
                    reason: Some("接收方拒绝了本次传输".into()),
                    resume: Vec::new(),
                },
            )
            .await?;
            // 等待回执送达后再结束（避免 conn 过早 drop 丢失 Ack）
            let _ = send.finish();
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            return Err(TransoraError::Rejected {
                reason: "用户拒绝".into(),
            });
        }
    };
    send_msg(
        &mut *send,
        &ProtocolMessage::Ack {
            accept: true,
            reason: None,
            resume,
        },
    )
    .await?;

    // 逐文件接收：以 FileDone 为分界（续传文件 append；RenameNew 时冲突文件换名）
    let mut received = Vec::with_capacity(files.len());
    for f in &files {
        let skip = resume_map.get(&f.name).copied().unwrap_or(0);
        // 续传中的文件不重命名（.part 与原任务绑定）；仅对"全新且有冲突"的文件重命名
        let rename = policy.filter(|_| skip == 0);
        match recv_one_file(recv, f, base_dir, skip, rename).await {
            Ok(path) => received.push(path.display().to_string()),
            Err(e) => {
                // 失败也必须回执 TaskResult（verified=false），不得悬挂
                let _ = send_msg(
                    &mut *send,
                    &ProtocolMessage::TaskResult {
                        verified: false,
                        reason: Some(e.to_string()),
                    },
                )
                .await;
                return Err(e);
            }
        }
    }

    // 全部完成：verified=true
    send_msg(
        &mut *send,
        &ProtocolMessage::TaskResult {
            verified: true,
            reason: None,
        },
    )
    .await?;
    let _ = send.finish();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    Ok((
        TaskOutcome {
            task_id: manifest.task_id.clone(),
            verified: true,
            reason: None,
            connection: connection.to_string(),
            files: manifest.files.clone(),
        },
        received,
    ))
}

/// `.part` 临时文件路径（与 manifest 相对名对应，仍在接收目录内）。
fn part_path(base_dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let target = base_dir.join(name);
    target.with_extension({
        let mut s = target
            .extension()
            .map(|e| e.to_os_string())
            .unwrap_or_default();
        s.push(".part");
        s
    })
}

/// 接收单个文件（协议流读取 + FileDone 校验边界）。
///
/// `skip > 0` 时为续传：先把本地 `.part` 的前 skip 字节重新喂入哈希
/// （磁盘顺序读，Spike D 实测 ~3 GB/s），再以 append 接收后续字节。
/// `rename = Some(true)` 时冲突目标自动重命名（`name (1).ext`），
/// 不覆盖已有文件；`None` 时保持原覆盖语义（用户已在弹窗确认）。
pub(crate) async fn recv_one_file(
    recv: &mut iroh::endpoint::RecvStream,
    f: &ManifestFile,
    base_dir: &std::path::Path,
    skip: u64,
    rename: Option<bool>,
) -> Result<std::path::PathBuf> {
    let target = if rename == Some(true) && skip == 0 {
        crate::paths::unique_target_path(base_dir, &f.name)?
    } else {
        crate::paths::safe_target_path(base_dir, &f.name)?
    };
    let part = target.with_extension({
        let mut s = target
            .extension()
            .map(|e| e.to_os_string())
            .unwrap_or_default();
        s.push(".part");
        s
    });

    let write_result = async {
        use sha2::Digest;
        use tokio::io::AsyncReadExt;
        let mut hasher = sha2::Sha256::new();
        // 续传：已收字节从磁盘重读进哈希（保证全文件一次哈希语义）
        if skip > 0 {
            let mut existing = tokio::fs::File::open(&part)
                .await
                .map_err(TransoraError::Io)?;
            let mut fed: u64 = 0;
            let mut buf = vec![0u8; crate::transfer::RECV_BUF_SIZE];
            while fed < skip {
                let want = buf.len().min((skip - fed) as usize);
                let n = existing
                    .read(&mut buf[..want])
                    .await
                    .map_err(TransoraError::Io)?;
                if n == 0 {
                    // .part 比探测时短（并发修改）：进度不可信，放弃续传
                    return Err(TransoraError::Protocol(format!("续传进度失效: {}", f.name)));
                }
                hasher.update(&buf[..n]);
                fed += n as u64;
            }
            drop(existing);
        }
        // 写线程：BufWriter（8MB）+ 有界 channel 解耦——网络读与磁盘写并行，
        // 单次 flush/sync（V1.5 性能项：512 MiB 基线 36→预期接近磁盘顺序写上限）
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(4);
        let part_for_writer = part.clone();
        let append = skip > 0;
        let writer_task = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            use std::io::Write;
            let file = if append {
                std::fs::OpenOptions::new()
                    .append(true)
                    .open(&part_for_writer)?
            } else {
                std::fs::File::create(&part_for_writer)?
            };
            let mut writer = std::io::BufWriter::with_capacity(8 * 1024 * 1024, file);
            while let Some(chunk) = rx.blocking_recv() {
                writer.write_all(&chunk)?;
            }
            writer.flush()?;
            writer
                .into_inner()
                .map_err(|e| e.into_error())?
                .sync_all()?;
            Ok(())
        });

        let mut remaining = f.size - skip;
        let mut buf = vec![0u8; crate::transfer::RECV_BUF_SIZE];
        let mut read_err: Option<TransoraError> = None;
        while remaining > 0 {
            let want = buf.len().min(remaining as usize);
            if let Err(e) = recv.read_exact(&mut buf[..want]).await {
                read_err = Some(TransoraError::Connection(format!("数据流中断: {e}")));
                break;
            }
            hasher.update(&buf[..want]);
            let chunk = buf[..want].to_vec();
            if tx.send(chunk).await.is_err() {
                read_err = Some(TransoraError::Io(std::io::Error::other(
                    "写线程已退出（磁盘写入失败）",
                )));
                break;
            }
            remaining -= want as u64;
        }
        drop(tx); // 结束写循环 → 写线程 flush + sync
        let writer_res = writer_task
            .await
            .map_err(|e| TransoraError::Io(std::io::Error::other(e)))?;
        writer_res.map_err(TransoraError::Io)?;
        if let Some(e) = read_err {
            return Err(e); // 写线程已 flush 收到的部分（.part 保留，可续传）
        }
        Ok::<String, TransoraError>(hex::encode(hasher.finalize()))
    }
    .await;

    match write_result {
        Ok(hash) => {
            if hash != f.sha256 {
                // 数据内容损坏：删除 .part（续传没有意义，必须重收）
                let _ = tokio::fs::remove_file(&part).await;
                return Err(TransoraError::IntegrityMismatch {
                    expected: f.sha256.clone(),
                    actual: hash,
                });
            }
            tokio::fs::rename(&part, &target)
                .await
                .map_err(TransoraError::Io)?;
            Ok(target)
        }
        Err(e) => {
            // 网络中断/IO 错误：保留 .part，重试可续传（数据未必损坏）
            Err(e)
        }
    }
}

/// 发送协议消息。`protocol::encode` 已含 4 字节长度前缀，直接写出。
async fn send_msg(send: &mut iroh::endpoint::SendStream, msg: &ProtocolMessage) -> Result<()> {
    let bytes = protocol::encode(msg)?;
    send.write_all(&bytes)
        .await
        .map_err(|e| TransoraError::Connection(format!("发送消息失败: {e}")))?;
    Ok(())
}

/// 读取协议消息。
async fn read_msg(recv: &mut iroh::endpoint::RecvStream) -> Result<ProtocolMessage> {
    let buf = read_frame(recv).await?;
    protocol::decode(&buf)
}

/// 通用帧写出：4 字节大端长度 + 帧体（浏览器会话握手等复用）。
pub async fn write_frame(send: &mut iroh::endpoint::SendStream, body: &[u8]) -> Result<()> {
    send.write_all(&(body.len() as u32).to_be_bytes())
        .await
        .map_err(|e| TransoraError::Connection(format!("发送消息失败: {e}")))?;
    send.write_all(body)
        .await
        .map_err(|e| TransoraError::Connection(format!("发送消息失败: {e}")))?;
    Ok(())
}

/// 通用帧读取（上限 `MAX_MANIFEST_BYTES`）。
pub async fn read_frame(recv: &mut iroh::endpoint::RecvStream) -> Result<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf)
        .await
        .map_err(|e| TransoraError::Connection(format!("读取消息失败: {e}")))?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > protocol::MAX_MANIFEST_BYTES {
        return Err(TransoraError::Protocol("消息超长".into()));
    }
    let mut buf = vec![0u8; len];
    recv.read_exact(&mut buf)
        .await
        .map_err(|e| TransoraError::Connection(format!("读取消息失败: {e}")))?;
    Ok(buf)
}

impl ProtocolMessage {
    /// 从 TransferManifest 构造线上 Manifest 消息。
    pub fn from_manifest(m: &TransferManifest) -> Self {
        ProtocolMessage::Manifest {
            protocol_version: m.protocol_version,
            task_id: m.task_id.clone(),
            files: m.files.clone(),
        }
    }
}

// ══════════════════════════════════════════════════════════════════
// 协议 v2：任务级多流并发（transora/transfer/2）
//
// 控制流（第一条 bi 流）：Manifest → Ack（同 v1 语义）→ … → TaskResult。
// 每个文件一条独立 bi 流：FileHeader{task_id, file_index} → 裸字节 → finish，
// 接收端校验后回 FileResult{file_index, verified}。
//
// 并发度：MAX_INFLIGHT_FILES（发送端）；接收端每流独立处理（流水线写线程）。
// 兼容：v1 保留（浏览器会话、旧版本）；v2 与 v1 的 manifest/Ack/TaskResult
// 结构一致，仅流结构不同。协议文档 §11。
// ══════════════════════════════════════════════════════════════════

/// v2 并发文件流硬上限（自适应窗口不会超过它）。
pub const MAX_INFLIGHT_FILES: usize = 8;
/// v2 并发文件流最小窗口。
pub const MIN_INFLIGHT_FILES: usize = 2;

/// 自适应并发窗口（V1.5）：
/// 小文件任务并发更高（隐藏每文件流建立开销），大文件任务降低并发
/// （避免多头随机读与写线程竞争磁盘带宽——实测大文件瓶颈在磁盘顺序写）。
/// 受 CPU 核数与 [MIN, MAX] 约束。
pub fn inflight_window(files: &[crate::protocol::ManifestFile]) -> usize {
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let avg_size = if files.is_empty() {
        0
    } else {
        files.iter().map(|f| f.size).sum::<u64>() / files.len() as u64
    };
    let by_size = if avg_size < 256 * 1024 {
        MAX_INFLIGHT_FILES
    } else if avg_size < 4 * 1024 * 1024 {
        4
    } else {
        MIN_INFLIGHT_FILES
    };
    // 不超过 CPU 核数的两倍（避免流任务挤压写线程）
    by_size
        .min(cpus * 2)
        .clamp(MIN_INFLIGHT_FILES, MAX_INFLIGHT_FILES)
}

/// 文件流首帧。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct FileHeader {
    pub task_id: String,
    pub file_index: usize,
}

/// 单文件结果（文件流尾帧）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct FileResult {
    pub file_index: usize,
    pub verified: bool,
    pub reason: Option<String>,
}

fn encode_v2<T: serde::Serialize>(v: &T) -> Result<Vec<u8>> {
    serde_json::to_vec(v).map_err(|e| TransoraError::Protocol(e.to_string()))
}

struct FileStreamOutcome {
    index: usize,
    name: String,
    size: u64,
    skip: u64,
    verified: bool,
}

/// 发送端（v2）：任务级多流并发。
pub async fn run_send_v2(
    conn: &iroh::endpoint::Connection,
    task_id: &str,
    files: Vec<(PathBuf, String)>,
    mut on_progress: impl FnMut(SessionProgress) + Send,
) -> Result<TaskOutcome> {
    let manifest = crate::transfer::Sender::build_manifest(task_id, &files)?;
    let total_bytes: u64 = manifest.files.iter().map(|f| f.size).sum();

    // 控制流：Manifest → Ack
    let (mut ctl_send, mut ctl_recv) = conn
        .open_bi()
        .await
        .map_err(|e| TransoraError::Connection(format!("打开流失败: {e}")))?;
    send_msg(&mut ctl_send, &ProtocolMessage::from_manifest(&manifest)).await?;
    let ack = read_msg(&mut ctl_recv).await?;
    let resume_map: HashMap<String, u64> = match &ack {
        ProtocolMessage::Ack {
            accept: true,
            resume,
            ..
        } => resume
            .iter()
            .filter(|r| r.offset > 0)
            .map(|r| (r.name.clone(), r.offset))
            .collect(),
        ProtocolMessage::Ack {
            accept: false,
            reason,
            ..
        } => {
            return Err(TransoraError::Rejected {
                reason: reason.clone().unwrap_or_else(|| "接收方拒绝".into()),
            });
        }
        other => return Err(TransoraError::Protocol(format!("期待 Ack, 收到 {other:?}"))),
    };
    let connection = connection_kind(conn);

    // 并发文件流：滑窗调度
    let mut handles: Vec<tokio::task::JoinHandle<Result<FileStreamOutcome>>> =
        Vec::with_capacity(files.len());
    let mut pending: Vec<(usize, &(PathBuf, String))> = files.iter().enumerate().collect();
    let mut done_bytes: u64 = 0;
    let mut all_file_verified = true;
    let window = inflight_window(&manifest.files);
    while !pending.is_empty() || !handles.is_empty() {
        while handles.len() < window {
            let Some((index, (path, rel_name))) = pending.pop() else {
                break;
            };
            let conn = conn.clone();
            let task_id = task_id.to_string();
            let rel_name = rel_name.clone();
            let meta = manifest.files[index].clone();
            let skip = resume_map
                .get(&rel_name)
                .copied()
                .filter(|off| *off > 0 && *off < meta.size)
                .unwrap_or(0);
            let path = path.clone();
            handles.push(tokio::spawn(async move {
                send_file_stream(&conn, &task_id, index, &path, &rel_name, &meta, skip).await
            }));
        }
        // 等待最早完成的句柄（保序取出）
        let h = handles.remove(0);
        let res = h
            .await
            .map_err(|e| TransoraError::Connection(format!("{e}")))??;
        all_file_verified &= res.verified;
        done_bytes += res.size - res.skip;
        on_progress(SessionProgress {
            task_id: task_id.to_string(),
            file_index: res.index,
            file_name: res.name,
            file_bytes: res.size,
            total_files: manifest.files.len(),
            total_bytes,
            done_bytes,
            resumed: res.skip,
        });
    }

    // 控制流收 TaskResult（文件级失败也由接收端汇总为 verified=false）
    let result = read_msg(&mut ctl_recv).await?;
    match result {
        ProtocolMessage::TaskResult { verified, reason } => {
            // 协议一致性：任务级结果必须与文件级结果一致（不得静默失配）
            if verified != all_file_verified {
                return Err(TransoraError::Protocol(
                    "文件级结果与任务级结果不一致".into(),
                ));
            }
            Ok(TaskOutcome {
                task_id: task_id.to_string(),
                verified,
                reason,
                connection,
                files: manifest.files.clone(),
            })
        }
        other => Err(TransoraError::Protocol(format!(
            "期待 TaskResult, 收到 {other:?}"
        ))),
    }
}

/// 发送单文件流（v2）。
async fn send_file_stream(
    conn: &iroh::endpoint::Connection,
    task_id: &str,
    index: usize,
    path: &PathBuf,
    rel_name: &str,
    meta: &crate::protocol::ManifestFile,
    skip: u64,
) -> Result<FileStreamOutcome> {
    let (mut send, mut recv) = conn
        .open_bi()
        .await
        .map_err(|e| TransoraError::Connection(format!("打开流失败: {e}")))?;
    let header = encode_v2(&FileHeader {
        task_id: task_id.to_string(),
        file_index: index,
    })?;
    write_frame(&mut send, &header).await?;

    let mut fh = tokio::fs::File::open(path)
        .await
        .map_err(TransoraError::Io)?;
    if skip > 0 {
        use tokio::io::AsyncSeekExt;
        fh.seek(std::io::SeekFrom::Start(skip))
            .await
            .map_err(TransoraError::Io)?;
    }
    let mut buf = vec![0u8; crate::transfer::RECV_BUF_SIZE];
    let mut remaining = meta.size - skip;
    while remaining > 0 {
        let n = tokio::io::AsyncReadExt::read(&mut fh, &mut buf)
            .await
            .map_err(TransoraError::Io)?;
        if n == 0 {
            break;
        }
        send.write_all(&buf[..n])
            .await
            .map_err(|e| TransoraError::Connection(format!("发送数据失败: {e}")))?;
        remaining -= n as u64;
    }
    let _ = send.finish();
    let res_body = read_frame(&mut recv).await?;
    let res: FileResult = serde_json::from_slice(&res_body)
        .map_err(|e| TransoraError::Protocol(format!("文件结果解析失败: {e}")))?;
    if res.file_index != index {
        return Err(TransoraError::Protocol("文件索引不匹配".into()));
    }
    Ok(FileStreamOutcome {
        index,
        name: rel_name.to_string(),
        size: meta.size,
        skip,
        verified: res.verified,
    })
}

/// 接收端（v2）：控制流处理 + 并发文件流接收。
pub async fn run_recv_v2(
    conn: &iroh::endpoint::Connection,
    base_dir: &std::path::Path,
    decide: impl FnOnce(IncomingContext) -> futures_util_boxed::PolicyFuture,
) -> Result<(TaskOutcome, Vec<String>)> {
    let (mut ctl_send, mut ctl_recv) = conn
        .accept_bi()
        .await
        .map_err(|e| TransoraError::Connection(format!("接受流失败: {e}")))?;
    let manifest_body = read_frame(&mut ctl_recv).await?;
    let msg = protocol::decode(&manifest_body)?;
    let ProtocolMessage::Manifest {
        protocol_version,
        task_id,
        files,
    } = msg
    else {
        return Err(TransoraError::Protocol("首个消息必须是 Manifest".into()));
    };
    if let Err(e) = protocol::validate_manifest(
        protocol_version,
        &files,
        MAX_FILES_PER_TASK,
        MAX_SINGLE_FILE_BYTES,
    ) {
        send_msg(
            &mut ctl_send,
            &ProtocolMessage::Ack {
                accept: false,
                reason: Some(e.to_string()),
                resume: Vec::new(),
            },
        )
        .await?;
        let _ = ctl_send.finish();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        return Err(e);
    }
    let manifest = Arc::new(TransferManifest {
        protocol_version,
        task_id,
        files: files.clone(),
    });

    let resume: Vec<protocol::ResumeFile> = files
        .iter()
        .filter_map(|f| {
            let part = part_path(base_dir, &f.name);
            let size = std::fs::metadata(&part).ok()?.len();
            (size > 0 && size < f.size).then(|| protocol::ResumeFile {
                name: f.name.clone(),
                offset: size,
            })
        })
        .collect();
    let resume_map: HashMap<String, u64> =
        resume.iter().map(|r| (r.name.clone(), r.offset)).collect();
    let conflicts: Vec<String> = files
        .iter()
        .filter(|f| {
            crate::paths::safe_target_path(base_dir, &f.name)
                .map(|p| p.exists())
                .unwrap_or(false)
        })
        .map(|f| f.name.clone())
        .collect();
    let need: u64 = files
        .iter()
        .map(|f| {
            f.size
                .saturating_sub(resume_map.get(&f.name).copied().unwrap_or(0))
        })
        .sum();
    if let Err(e) = crate::transfer::check_disk_space(base_dir, need) {
        send_msg(
            &mut ctl_send,
            &ProtocolMessage::Ack {
                accept: false,
                reason: Some(e.to_string()),
                resume: Vec::new(),
            },
        )
        .await?;
        let _ = ctl_send.finish();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        return Err(e);
    }

    let connection = connection_kind(conn);
    let policy = decide(IncomingContext {
        manifest: manifest.clone(),
        resume: resume.clone(),
        conflicts,
    })
    .await;
    let policy_code = match policy {
        AcceptPolicy::Accept => 1u8,
        AcceptPolicy::RenameNew => 2u8,
        AcceptPolicy::Reject => {
            send_msg(
                &mut ctl_send,
                &ProtocolMessage::Ack {
                    accept: false,
                    reason: Some("接收方拒绝了本次传输".into()),
                    resume: Vec::new(),
                },
            )
            .await?;
            let _ = ctl_send.finish();
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            return Err(TransoraError::Rejected {
                reason: "用户拒绝".into(),
            });
        }
    };
    send_msg(
        &mut ctl_send,
        &ProtocolMessage::Ack {
            accept: true,
            reason: None,
            resume,
        },
    )
    .await?;

    // 并发接收：每文件流独立任务，共享完成计数
    let completed = Arc::new(Mutex::new(HashMap::<usize, bool>::new()));
    let received_paths = Arc::new(Mutex::new(HashMap::<usize, String>::new()));
    let expected = files.len();
    let mut handled = 0usize;
    while handled < expected {
        let (mut fsend, mut frecv) = match conn.accept_bi().await {
            Ok(s) => s,
            Err(_) => break,
        };
        handled += 1;
        let Ok(header_body) = read_frame(&mut frecv).await else {
            continue;
        };
        let Ok(header) = serde_json::from_slice::<FileHeader>(&header_body) else {
            continue;
        };
        let Some(meta) = manifest.files.get(header.file_index).cloned() else {
            continue;
        };
        let skip = resume_map.get(&meta.name).copied().unwrap_or(0);
        let rename = (policy_code == 2).then_some(true).filter(|_| skip == 0);
        let completed = completed.clone();
        let received_paths = received_paths.clone();
        let base_dir = base_dir.to_path_buf();
        tokio::spawn(async move {
            let outcome = recv_one_file(&mut frecv, &meta, &base_dir, skip, rename).await;
            let verified = outcome.is_ok();
            let reason = match &outcome {
                Ok(_) => None,
                Err(e) => Some(e.user_message()),
            };
            if let Ok(p) = outcome {
                received_paths
                    .lock()
                    .unwrap()
                    .insert(header.file_index, p.display().to_string());
            }
            completed
                .lock()
                .unwrap()
                .insert(header.file_index, verified);
            let res = encode_v2(&FileResult {
                file_index: header.file_index,
                verified,
                reason,
            })
            .unwrap_or_default();
            let _ = write_frame(&mut fsend, &res).await;
            let _ = fsend.finish();
        });
    }

    // 等待所有文件流任务完成（超时保护：最长 5 分钟静默）
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(300);
    loop {
        {
            let c = completed.lock().unwrap();
            if c.len() >= expected {
                break;
            }
        }
        if tokio::time::Instant::now() > deadline {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }

    let (verified, missing) = {
        let c = completed.lock().unwrap();
        let all = c.len() >= expected && c.values().all(|v| *v);
        (all, c.len() < expected)
    };
    send_msg(
        &mut ctl_send,
        &ProtocolMessage::TaskResult {
            verified,
            reason: (!verified).then(|| {
                if missing {
                    "部分文件未完成".to_string()
                } else {
                    "部分文件校验失败".to_string()
                }
            }),
        },
    )
    .await?;
    let _ = ctl_send.finish();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    let mut received = Vec::with_capacity(expected);
    {
        let rp = received_paths.lock().unwrap();
        for i in 0..expected {
            if let Some(p) = rp.get(&i) {
                received.push(p.clone());
            }
        }
    }
    Ok((
        TaskOutcome {
            task_id: manifest.task_id.clone(),
            verified,
            reason: None,
            connection,
            files: manifest.files.clone(),
        },
        received,
    ))
}

#[cfg(test)]
mod inflight_tests {
    use super::*;
    use crate::protocol::ManifestFile;

    fn mf(size: u64) -> ManifestFile {
        ManifestFile {
            name: "f".into(),
            size,
            sha256: hex::encode([0u8; 32]),
        }
    }

    #[test]
    fn adaptive_window_by_file_size() {
        // 与实现一致：结果受 CPU 核数封顶（runner 核数不定，期望值按环境计算）
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let cap = (cpus * 2).clamp(MIN_INFLIGHT_FILES, MAX_INFLIGHT_FILES);
        // 小文件（<256 KiB）→ 最大窗口
        let small = vec![mf(64 * 1024); 10];
        assert_eq!(inflight_window(&small), MAX_INFLIGHT_FILES.min(cap));
        // 中等（<4 MiB）→ 4
        let mid = vec![mf(1024 * 1024); 10];
        assert_eq!(inflight_window(&mid), 4.min(cap));
        // 大文件 → 最小窗口（磁盘顺序写瓶颈）
        let big = vec![mf(512 * 1024 * 1024); 2];
        assert_eq!(inflight_window(&big), MIN_INFLIGHT_FILES);
        // 边界：空清单不 panic
        assert!(inflight_window(&[]) >= MIN_INFLIGHT_FILES);
    }
}
