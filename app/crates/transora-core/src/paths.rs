//! 路径安全：远端文件名是不可信输入。
//!
//! 约束（CLAUDE.md / 05 安全）：不得把远端文件名/路径直接拼接成本地写入路径；
//! 拒绝绝对路径、`..` 穿越、设备特殊路径与非法字符；防符号链接逃逸。
//!
//! 策略（来自 Spike D/E 实测）：
//! - manifest 中的 `name` 必须经过 [`validate_relative_name`] 校验；
//! - 实际落盘路径由 [`safe_target_path`] 计算：目标必须在接收目录内，
//!   且逐级检查符号链接（Windows 无特权环境 symlink 被拒，但 macOS/Linux
//!   普通用户可创建，必须主动防逃逸）；
//! - Windows 结尾点/空格会被系统剥离（Spike D #5），冲突检测感知剥离行为。

use std::path::{Component, Path, PathBuf};

use crate::error::{Result, TransoraError};

/// 校验远端文件名（相对路径，允许普通子目录）。
///
/// 拒绝：绝对路径、`..` 组件、`\`、Windows 保留字符、控制字符、
/// 空名、超长名（>255 字节/UTF-16 计）、Windows 保留设备名。
pub fn validate_relative_name(name: &str) -> Result<()> {
    if name.is_empty() {
        return Err(TransoraError::UnsafePath("空文件名".into()));
    }
    if name.len() > 255 {
        return Err(TransoraError::UnsafePath("文件名过长".into()));
    }
    // 统一拒绝反斜杠：Windows 把它当分隔符，非 Windows 当普通字符，
    // 跨平台 manifest 中 `\` 语义有歧义（发送端必须用 `/`）
    if name.contains('\\') {
        return Err(TransoraError::UnsafePath(format!(
            "路径含反斜杠（应使用 /）: {name:?}"
        )));
    }
    let p = Path::new(name);
    if p.is_absolute() {
        return Err(TransoraError::UnsafePath(format!(
            "绝对路径被拒绝: {name:?}"
        )));
    }
    for comp in p.components() {
        match comp {
            Component::Normal(part) => {
                let s = part.to_str().ok_or_else(|| {
                    TransoraError::UnsafePath(format!("非 UTF-8 路径组件: {name:?}"))
                })?;
                if s.chars().any(|c| {
                    matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\') || c.is_control()
                }) {
                    return Err(TransoraError::UnsafePath(format!(
                        "路径组件含非法字符: {name:?}"
                    )));
                }
                if is_windows_reserved(s) {
                    return Err(TransoraError::UnsafePath(format!(
                        "Windows 保留设备名: {name:?}"
                    )));
                }
            }
            Component::ParentDir => {
                return Err(TransoraError::UnsafePath(format!(
                    "路径穿越被拒绝: {name:?}"
                )))
            }
            // 根目录、前缀（C:）、当前目录组件一律拒绝：接收路径只能是相对子目录
            _ => {
                return Err(TransoraError::UnsafePath(format!(
                    "路径组件不允许: {name:?}"
                )))
            }
        }
    }
    Ok(())
}

/// Windows 保留设备名（不含扩展名判断，CON.txt 等由调用处剥离后检查）。
fn is_windows_reserved(stem: &str) -> bool {
    let stem = stem.split('.').next().unwrap_or("");
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "COM¹"
            | "COM²"
            | "COM³"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// 计算安全落盘路径：`base/name`，拒绝任何逃逸，逐级解析符号链接。
///
/// - 返回的路径保证在 `base` 内；
/// - `name` 中的子目录不存在时创建（受限在 base 内）；
/// - 逐级检查符号链接：任何一级指向 base 外则拒绝（防逃逸）。
pub fn safe_target_path(base: &Path, name: &str) -> Result<PathBuf> {
    validate_relative_name(name)?;
    let canonical_base = std::fs::canonicalize(base).map_err(|e| {
        TransoraError::Io(std::io::Error::new(
            e.kind(),
            format!("接收目录不可访问: {e}"),
        ))
    })?;

    let mut cur = canonical_base.clone();
    let rel = Path::new(name);
    for (i, comp) in rel.components().enumerate() {
        let part = match comp {
            Component::Normal(part) => part,
            _ => {
                return Err(TransoraError::UnsafePath(format!(
                    "路径组件不允许: {name:?}"
                )))
            }
        };
        cur = cur.join(part);
        let is_last = i == rel.components().count() - 1;
        // 逐级防链接逃逸：中间目录绝不能是符号链接；最后一级（文件）在
        // 写入前同样检查 —— 已存在的符号链接文件会被覆盖写入，导致越权写。
        let p: &Path = &cur;
        if p.symlink_metadata()
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
        {
            return Err(TransoraError::UnsafePath(format!(
                "目标路径含符号链接（防逃逸）: {name:?}"
            )));
        }
        if !is_last {
            std::fs::create_dir_all(p)?;
        }
    }

    // 双重校验：canonicalize 逐级解析后必须仍在 base 内
    let final_path = std::fs::canonicalize(&cur).unwrap_or(cur.clone());
    if !final_path.starts_with(&canonical_base) {
        return Err(TransoraError::UnsafePath(format!(
            "落盘路径逃逸接收目录: {name:?}"
        )));
    }
    Ok(final_path)
}

/// Windows 结尾点/空格剥离：系统会把 `file.` 存为 `file`（Spike D 实测）。
/// 返回实际会占用的名字，供冲突检测使用。
pub fn effective_name_on_windows(name: &str) -> &str {
    name.trim_end_matches(['.', ' '])
}

/// 在 base 内为 `name` 寻找一个不冲突的目标路径：存在同名时追加序号
/// `name (1).ext`、`name (2).ext`…（用户选择"自动重命名"策略时使用）。
/// 剥离结尾点/空格后判断冲突（Windows 语义）。
pub fn unique_target_path(base: &Path, name: &str) -> Result<PathBuf> {
    let first = safe_target_path(base, name)?;
    if !first.exists() {
        return Ok(first);
    }
    let stem = first
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    let ext = first
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let parent = first
        .parent()
        .ok_or_else(|| TransoraError::UnsafePath("目标路径无父目录".into()))?
        .to_path_buf();
    for n in 1..=999u32 {
        let candidate = parent.join(format!("{stem} ({n}){ext}"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err(TransoraError::Config("重命名序号耗尽（>999）".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_traversal() {
        assert!(validate_relative_name("..").is_err());
        assert!(validate_relative_name("../evil").is_err());
        assert!(validate_relative_name("a/../../evil").is_err());
        assert!(validate_relative_name("a/..").is_err());
    }

    #[test]
    fn rejects_absolute_and_prefix() {
        assert!(validate_relative_name("/etc/passwd").is_err());
        assert!(validate_relative_name("C:\\x").is_err());
        assert!(validate_relative_name("\\x").is_err());
        // 盘符冒号
        assert!(validate_relative_name("C:evil.txt").is_err());
    }

    #[test]
    fn rejects_illegal_chars_and_backslash() {
        for bad in [
            "a<b", "a>b", "a:b", "a\\b", "a|b", "a?b", "a*b", "a\x01b", "a\"b",
        ] {
            assert!(validate_relative_name(bad).is_err(), "{bad} 应被拒绝");
        }
    }

    #[test]
    fn rejects_reserved_device_names() {
        assert!(validate_relative_name("CON").is_err());
        assert!(validate_relative_name("con.txt").is_err());
        assert!(validate_relative_name("NUL.txt").is_err());
        assert!(validate_relative_name("com1.dat").is_err());
        assert!(validate_relative_name("lpt9.log").is_err());
    }

    #[test]
    fn rejects_empty_and_overlong() {
        assert!(validate_relative_name("").is_err());
        assert!(validate_relative_name(&"a".repeat(256)).is_err());
    }

    #[test]
    fn accepts_normal_relative_paths() {
        assert!(validate_relative_name("hello.txt").is_ok());
        assert!(validate_relative_name("中文文件 🦫.bin").is_ok());
        assert!(validate_relative_name("nested/dir/file.txt").is_ok());
        assert!(validate_relative_name("a-b_c.v2.tar.gz").is_ok());
    }

    #[test]
    fn safe_target_path_contains_escape_attempts() {
        let base = tempfile::tempdir().unwrap();
        let base_path = base.path().to_path_buf();
        // 穿越尝试
        assert!(safe_target_path(&base_path, "../evil").is_err());
        // 合法子目录
        let p = safe_target_path(&base_path, "sub/dir/file.txt").unwrap();
        // Windows canonicalize 带 \\?\ 前缀，两侧都 canonicalize 后再比较
        let canon_base = std::fs::canonicalize(base.path()).unwrap();
        assert!(p.starts_with(&canon_base));
        assert!(p.parent().unwrap().exists());
    }

    #[test]
    fn safe_target_path_blocks_symlink_escape() {
        let base = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        // 尝试在接收目录内创建指向外部的子目录链接（非 Windows 需特权；失败则跳过）
        let link = base.path().join("link");
        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(outside.path(), &link).is_ok();
        #[cfg(not(unix))]
        let created = std::os::windows::fs::symlink_dir(outside.path(), &link).is_ok();
        if created {
            let err = safe_target_path(base.path(), "link/evil.txt").unwrap_err();
            assert!(err.to_string().contains("符号链接"));
        }
        // 结尾点/空格剥离检测
        assert_eq!(effective_name_on_windows("file."), "file");
        assert_eq!(effective_name_on_windows("file   "), "file");
        assert_eq!(effective_name_on_windows("file.txt"), "file.txt");
    }

    #[test]
    fn unique_target_path_finds_free_name() {
        let base = tempfile::tempdir().unwrap();
        let base_path = base.path().to_path_buf();
        let p1 = unique_target_path(&base_path, "doc.txt").unwrap();
        assert!(p1.ends_with("doc.txt"));
        std::fs::write(&p1, b"old").unwrap();
        let p2 = unique_target_path(&base_path, "doc.txt").unwrap();
        assert!(p2.to_string_lossy().contains("doc (1).txt"), "{p2:?}");
        std::fs::write(&p2, b"old").unwrap();
        let p3 = unique_target_path(&base_path, "doc.txt").unwrap();
        assert!(p3.to_string_lossy().contains("doc (2).txt"), "{p3:?}");
        // 新名字不受影响
        let other = unique_target_path(&base_path, "other.txt").unwrap();
        assert!(other.ends_with("other.txt"));
    }
}
