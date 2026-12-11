//! 传输任务核心：与网络解耦的落盘/校验逻辑与任务状态机。
//!
//! 设计（来自 Spike A/D/E 结论）：
//! - 落盘：目标目录内 `.part` 临时文件 → 流式 SHA-256 → 校验通过 → 原子 rename；
//! - 校验失败必须删除临时文件且不得标记成功（产品红线）；
//! - 网络流抽象为 `std::io::Read`，iroh/noq 流由调用方适配（core 不依赖网络类型）；
//! - V1.0 吞吐策略：单流顺序 + 1 MiB 缓冲；写入/校验流水线化列 V1.5。

use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Result, TransoraError};
use crate::paths::safe_target_path;
use crate::protocol::ManifestFile;

/// 接收缓冲区（1 MiB，Spike F 基线下的合理起点；调优列 V1.5）。
pub const RECV_BUF_SIZE: usize = 1024 * 1024;

/// 磁盘空间预检：接收目录所在盘剩余空间必须容纳任务总大小（扣除续传部分）。
///
/// 预留 64 MiB 余量（系统/数据库写入等），不足时返回带明确原因的错误，
/// 接收端据此拒绝任务（不收一半才失败，避免不可解释的错误）。
pub fn check_disk_space(base_dir: &Path, required_bytes: u64) -> Result<()> {
    const RESERVED: u64 = 64 * 1024 * 1024;
    let available = fs2::available_space(base_dir)?;
    if available < required_bytes + RESERVED {
        return Err(TransoraError::Config(format!(
            "磁盘空间不足：需要 {}，可用 {}（含 64 MiB 系统余量）",
            human_bytes(required_bytes),
            human_bytes(available)
        )));
    }
    Ok(())
}

/// 字节数的人读格式（错误信息用）。
fn human_bytes(n: u64) -> String {
    if n >= 1024 * 1024 * 1024 {
        format!("{:.2} GiB", n as f64 / 1024.0 / 1024.0 / 1024.0)
    } else if n >= 1024 * 1024 {
        format!("{:.1} MiB", n as f64 / 1024.0 / 1024.0)
    } else {
        format!("{n} B")
    }
}

/// 传输任务状态机（本地展示语义，与 transfers.status 列一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    Connecting,
    Active,
    Verifying,
    Done,
    Failed,
    Cancelled,
}

impl TaskStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Connecting => "connecting",
            Self::Active => "active",
            Self::Verifying => "verifying",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// 接收单个文件：从 `read` 流式读取 `file.size` 字节，校验后原子落盘。
///
/// 返回实际 SHA-256 hex。任何失败：删除 `.part`，返回错误，不得标记成功。
pub fn receive_file(
    mut read: impl Read,
    file: &ManifestFile,
    base_dir: &Path,
) -> Result<std::path::PathBuf> {
    let target = safe_target_path(base_dir, &file.name)?;
    let part_path = part_file_path(&target);

    let mut hasher = Sha256::new();
    // WriteFile 兜底：失败时清理临时文件
    let write_result = (|| -> Result<()> {
        use std::io::Write;
        let mut out = std::fs::File::create(&part_path)?;
        let mut remaining = file.size;
        let mut buf = vec![0u8; RECV_BUF_SIZE.min(file.size.max(1) as usize)];
        while remaining > 0 {
            let want = buf.len().min(remaining as usize);
            // 网络流 EOF 早于 manifest 声明的 size → 数据不完整
            let n = read_full(&mut read, &mut buf[..want])?;
            if n == 0 {
                return Err(TransoraError::Protocol(format!(
                    "数据流提前结束: {}",
                    file.name
                )));
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n])?;
            remaining -= n as u64;
        }
        out.flush()?;
        out.sync_all()?;
        Ok(())
    })();

    if let Err(e) = write_result {
        let _ = std::fs::remove_file(&part_path);
        return Err(e);
    }

    let got = hex::encode(hasher.finalize());
    if got != file.sha256 {
        let _ = std::fs::remove_file(&part_path);
        return Err(TransoraError::IntegrityMismatch {
            expected: file.sha256.clone(),
            actual: got,
        });
    }

    // 原子替换（Windows: MOVEFILE_REPLACE_EXISTING，Spike D 已验证）
    std::fs::rename(&part_path, &target)?;
    Ok(target)
}

/// 从 read 读满 `buf`（可少读但只有 EOF 时），返回读取字节数；EOF 且未读到任何字节返回 0。
fn read_full(read: &mut impl Read, buf: &mut [u8]) -> Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match read.read(&mut buf[filled..]) {
            Ok(0) => break, // EOF
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(TransoraError::Io(e)),
        }
    }
    Ok(filled)
}

/// `.part` 临时文件路径。并行任务的文件名冲突防护：附加任务 ID 前缀由调用方保证
///（当前 V1.0 单任务串行；并发列入 V1.5）。
fn part_file_path(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    target.with_file_name(name)
}

/// 传输任务清单（发送端准备；经 `ProtocolMessage::Manifest` 上线）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TransferManifest {
    pub protocol_version: u32,
    pub task_id: String,
    pub files: Vec<ManifestFile>,
}

/// 把用户选择的路径（文件或文件夹）展开为发送清单。
///
/// - 文件：相对名 = 文件名；
/// - 文件夹：递归展开，相对名 = `文件夹名/子路径/文件名`（保留目录结构），
///   符号链接一律跳过（防逃逸与循环）；空目录忽略；
/// - 每个相对名都经 `validate_relative_name` 校验；总数不超过
///   `protocol::MAX_FILES_PER_TASK`。
pub fn expand_send_paths(paths: &[PathBuf]) -> Result<Vec<(PathBuf, String)>> {
    let mut out: Vec<(PathBuf, String)> = Vec::new();
    for p in paths {
        // 顶层链接一律拒绝（symlink_metadata 不跟随链接）
        let meta = std::fs::symlink_metadata(p)?;
        if meta.is_file() {
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| TransoraError::UnsafePath(format!("非 UTF-8 文件名: {p:?}")))?
                .to_string();
            crate::paths::validate_relative_name(&name)?;
            out.push((p.clone(), name));
        } else if meta.is_dir() {
            let root_name = p
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| TransoraError::UnsafePath(format!("非 UTF-8 目录名: {p:?}")))?
                .to_string();
            crate::paths::validate_relative_name(&root_name)?;
            collect_dir(p, &root_name, &mut out)?;
        } else {
            // 符号链接等特殊文件：直接拒绝（不跟随）
            return Err(TransoraError::UnsafePath(format!(
                "不支持的文件类型（符号链接/设备）: {p:?}"
            )));
        }
        if out.len() > crate::protocol::MAX_FILES_PER_TASK {
            return Err(TransoraError::ManifestLimit(format!(
                "待发送文件数超过上限 {}",
                crate::protocol::MAX_FILES_PER_TASK
            )));
        }
    }
    Ok(out)
}

fn collect_dir(dir: &Path, rel_prefix: &str, out: &mut Vec<(PathBuf, String)>) -> Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        // 用 symlink_metadata 判断：链接一律跳过（不跟随，防逃逸）
        let meta = std::fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            tracing::debug!("跳过符号链接（不跟随）");
            continue;
        }
        let name = entry
            .file_name()
            .to_str()
            .ok_or_else(|| TransoraError::UnsafePath(format!("非 UTF-8 文件名: {path:?}")))?
            .to_string();
        crate::paths::validate_relative_name(&name)?;
        let rel = format!("{rel_prefix}/{name}");
        if meta.is_dir() {
            collect_dir(&path, &rel, out)?;
        } else if meta.is_file() {
            out.push((path, rel));
            if out.len() > crate::protocol::MAX_FILES_PER_TASK {
                return Err(TransoraError::ManifestLimit(format!(
                    "待发送文件数超过上限 {}",
                    crate::protocol::MAX_FILES_PER_TASK
                )));
            }
        }
        // 其他类型（socket 等）跳过
    }
    Ok(())
}

/// 发送端准备：为本地文件列表计算 manifest（SHA-256 + size）。
///
/// 名字取自路径末段（或相对名），发送前在本机完成哈希。
pub struct Sender;

impl Sender {
    pub fn build_manifest(task_id: &str, files: &[(PathBuf, String)]) -> Result<TransferManifest> {
        let mut out = Vec::with_capacity(files.len());
        for (path, rel_name) in files {
            let meta = std::fs::metadata(path)?;
            if !meta.is_file() {
                return Err(TransoraError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("不是常规文件: {}", path.display()),
                )));
            }
            crate::paths::validate_relative_name(rel_name)?;
            let mut hasher = Sha256::new();
            let mut f = std::fs::File::open(path)?;
            std::io::copy(&mut f, &mut hasher)?;
            out.push(ManifestFile {
                name: rel_name.clone(),
                size: meta.len(),
                sha256: hex::encode(hasher.finalize()),
            });
        }
        Ok(TransferManifest {
            protocol_version: crate::PROTOCOL_VERSION,
            task_id: task_id.to_string(),
            files: out,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn mk(name: &str, content: &[u8]) -> ManifestFile {
        use sha2::Digest as _;
        ManifestFile {
            name: name.into(),
            size: content.len() as u64,
            sha256: hex::encode(Sha256::digest(content)),
        }
    }

    #[test]
    fn receive_file_roundtrip_and_verify() {
        let base = tempfile::tempdir().unwrap();
        let content = b"hello transora \xe4\xb8\xad\xe6\x96\x87 \xf0\x9f\xab\xab";
        let meta = mk("out/hello.txt", content);
        let path = receive_file(Cursor::new(content.to_vec()), &meta, base.path()).unwrap();
        assert!(path.exists());
        assert_eq!(std::fs::read(&path).unwrap(), content);
        // 临时文件已消失
        assert!(!part_file_path(&path).exists());
    }

    #[test]
    fn receive_file_rejects_hash_mismatch_and_cleans_up() {
        let base = tempfile::tempdir().unwrap();
        let mut meta = mk("bad.txt", b"abcdef");
        meta.sha256 = hex::encode([0xEE; 32]);
        assert!(receive_file(Cursor::new(b"abcdef".to_vec()), &meta, base.path()).is_err());
        // 不留下临时文件，也不落正式文件
        let leftovers: Vec<_> = std::fs::read_dir(base.path()).unwrap().collect();
        assert!(leftovers.is_empty(), "校验失败必须清理临时文件");
    }

    #[test]
    fn receive_file_rejects_truncated_stream() {
        let base = tempfile::tempdir().unwrap();
        let meta = mk("trunc.bin", b"0123456789");
        assert!(receive_file(Cursor::new(b"01234".to_vec()), &meta, base.path()).is_err());
    }

    #[test]
    fn receive_file_overwrites_existing_target() {
        let base = tempfile::tempdir().unwrap();
        let old = base.path().join("over.bin");
        std::fs::write(&old, b"old").unwrap();
        let meta = mk("over.bin", b"new");
        receive_file(Cursor::new(b"new".to_vec()), &meta, base.path()).unwrap();
        assert_eq!(std::fs::read(&old).unwrap(), b"new");
    }

    #[test]
    fn receive_file_rejects_unsafe_name() {
        let base = tempfile::tempdir().unwrap();
        let meta = mk("../escape.txt", b"x");
        assert!(receive_file(Cursor::new(b"x".to_vec()), &meta, base.path()).is_err());
    }

    #[test]
    fn task_status_names_match_db_values() {
        assert_eq!(TaskStatus::Done.as_str(), "done");
        assert_eq!(TaskStatus::Failed.as_str(), "failed");
    }

    #[test]
    fn sender_manifest_hashes_correctly() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("data.bin");
        std::fs::write(&f, b"payload").unwrap();
        let manifest = Sender::build_manifest("t1", &[(f.clone(), "data.bin".into())]).unwrap();
        assert_eq!(manifest.files.len(), 1);
        assert_eq!(manifest.files[0].size, 7);
        assert_eq!(
            manifest.files[0].sha256,
            hex::encode(Sha256::digest(b"payload"))
        );
    }

    #[test]
    fn expand_handles_files_and_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        std::fs::create_dir_all(root.join("sub/deep")).unwrap();
        std::fs::write(root.join("a.txt"), b"a").unwrap();
        std::fs::write(root.join("sub/b.txt"), b"b").unwrap();
        std::fs::write(root.join("sub/deep/c.bin"), b"c").unwrap();
        std::fs::create_dir_all(root.join("empty")).unwrap();

        let single = dir.path().join("solo.txt");
        std::fs::write(&single, b"s").unwrap();

        let expanded = expand_send_paths(&[single.clone(), root.clone()]).unwrap();
        let names: Vec<&str> = expanded.iter().map(|(_, n)| n.as_str()).collect();
        assert!(names.contains(&"solo.txt"));
        assert!(names.contains(&"proj/a.txt"));
        assert!(names.contains(&"proj/sub/b.txt"));
        assert!(names.contains(&"proj/sub/deep/c.bin"));
        // 空目录不产生条目
        assert_eq!(names.len(), 4);
        // 顺序稳定（目录内按名排序）
        let proj_names: Vec<&str> = names
            .iter()
            .filter(|n| n.starts_with("proj/"))
            .copied()
            .collect();
        assert_eq!(
            proj_names,
            vec!["proj/a.txt", "proj/sub/b.txt", "proj/sub/deep/c.bin"]
        );
    }

    #[test]
    fn expand_rejects_symlink_top_level() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.txt");
        std::fs::write(&real, b"x").unwrap();
        let link = dir.path().join("link.txt");
        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(&real, &link).is_ok();
        #[cfg(not(unix))]
        let created = std::os::windows::fs::symlink_file(&real, &link).is_ok();
        if created {
            assert!(
                expand_send_paths(&[link]).is_err(),
                "顶层符号链接必须被拒绝"
            );
        }
    }
}
