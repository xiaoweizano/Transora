//! Transora Spike D PoC：Windows 文件系统行为验证（纯 std，无外部依赖）。
//!
//! 验证传输层落盘策略依赖的平台行为，每项均为可重复运行的单测：
//! 1. 原子替换：`fs::rename` 对已存在目标的覆盖行为（Windows vs POSIX 语义）
//! 2. 长路径：>260 字符路径在 Windows 上是否可用（LongPathsEnabled / `\\?\` 前缀）
//! 3. 特殊字符：Unicode 文件名、emoji、结尾空格与点（Windows 陷阱）
//! 4. 符号链接：创建是否需要特权、路径逃逸风险
//! 5. 顺序写吞吐基线（Spike F 的本地 I/O 部分）
//!
//! 运行：cargo test --release -- --nocapture

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

fn tmp_dir(name: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!("transora-spike-d-{name}"));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    base
}

/// 验证 1：Windows 上 std::fs::rename 能否覆盖已存在文件。
///
/// Rust std 在 Windows 上使用 MoveFileExW(MOVEFILE_REPLACE_EXISTING)，
/// 预期：可覆盖普通文件。对传输层"完成校验后原子替换"策略至关重要。
#[test]
fn test_rename_overwrites_existing() {
    let dir = tmp_dir("rename");
    let a = dir.join("a.bin");
    let b = dir.join("b.bin");
    fs::write(&a, b"new content").unwrap();
    fs::write(&b, b"old content").unwrap();
    fs::rename(&a, &b).expect("rename over existing must succeed on Windows (MOVEFILE_REPLACE_EXISTING)");
    assert_eq!(fs::read(&b).unwrap(), b"new content");
    assert!(!a.exists());
    fs::remove_dir_all(dir).unwrap();
}

/// 验证 2：rename 覆盖只读目标文件（Windows 特有失败模式）。
///
/// 只读属性会导致覆盖失败 —— 传输层必须预先检测目标只读属性。
#[test]
fn test_rename_over_readonly_target() {
    let dir = tmp_dir("rename-ro");
    let a = dir.join("a.bin");
    let b = dir.join("b.bin");
    fs::write(&a, b"new").unwrap();
    fs::write(&b, b"old").unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_READONLY = 0x1
        set_readonly(&b);
        assert!(fs::metadata(&b).unwrap().file_attributes() & 0x1 != 0);
        let res = fs::rename(&a, &b);
        // Windows：只读目标 → Permission denied（需要传输层处理）
        if res.is_ok() {
            println!("  [info] readonly target was replaced (unexpected on stock Windows)");
        } else {
            println!("  [info] readonly target rename failed as expected: {}", res.err().unwrap());
        }
        let _ = clear_readonly(&b);
    }
    #[cfg(not(windows))]
    {
        fs::rename(&a, &b).unwrap();
    }
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(windows)]
fn set_readonly(p: &Path) {
    // std 未暴露属性设置接口，PoC 用 attrib 命令设置只读位
    let _ = std::process::Command::new("cmd")
        .args(["/c", "attrib", "+r", &p.to_string_lossy()])
        .status();
}

#[cfg(windows)]
fn clear_readonly(p: &Path) -> std::io::Result<()> {
    let _ = std::process::Command::new("cmd")
        .args(["/c", "attrib", "-r", &p.to_string_lossy()])
        .status();
    fs::remove_file(p)
}

/// 验证 3：长路径（> 260 字符）可用性。
///
/// Windows 10 默认 LongPathsEnabled 视注册表而定；std 对 \\?\ 前缀透明处理有限。
/// 结论将决定传输层是否需要 `\\?\` 前缀规范化（V1.0 必须处理）。
#[test]
fn test_long_paths() {
    let dir = tmp_dir("longpath");
    let mut p = dir.clone();
    // 构造 > 300 字符的路径
    let mut full = dir.to_string_lossy().to_string();
    while full.chars().count() < 320 {
        let seg = p.join("segment_with_reasonable_length_name_0001234567890");
        if let Some(s) = seg.to_str() {
            full = s.to_string();
        }
        p = p.join("segment_with_reasonable_length_name_0001234567890");
    }
    println!("  path length: {}", full.chars().count());
    let res = fs::create_dir_all(&p);
    match res {
        Ok(()) => {
            fs::write(&p.join("f.txt"), b"x").unwrap_or_else(|e| {
                println!("  [info] create_dir_all ok but write failed: {e}");
            });
            println!("  [info] long path create+write OK (long paths enabled or rustc workaround active)");
        }
        Err(e) => println!("  [info] long path FAILED as expected when LongPathsEnabled=0: {e}"),
    }
    fs::remove_dir_all(dir).unwrap();
}

/// 验证 4：特殊字符文件名。
///
/// Windows 文件名不允许：`< > : " | ? *` 及控制字符，结尾的空格/点会被静默剥离。
/// 传输层接收文件名时必须保留原始名并校验，重命名策略需感知剥离行为。
#[test]
fn test_special_chars() {
    let dir = tmp_dir("chars");
    // Unicode/中文/emoji —— 应当全部成功
    for name in ["中文文件.txt", "emoji 🦫.bin", "space in name .md", "ünïcödé"] {
        let p = dir.join(name);
        fs::write(&p, b"x").expect(&format!("write {name}"));
        assert!(p.exists(), "exists {name}");
    }
    // 结尾点/空格：Windows 创建成功但存储名被剥离（读取时名字不同）——传输层必须防
    let trick = dir.join("file.");
    match fs::write(&trick, b"x") {
        Ok(()) => {
            let names: Vec<_> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
            let stripped = names.iter().any(|n| n.to_string_lossy() == "file");
            println!("  [info] 'file.' stored as 'file' (stripped): {stripped}");
        }
        Err(e) => println!("  [info] trailing dot rejected: {e}"),
    }
    // 非法字符应被 std 拒绝
    assert!(fs::write(dir.join("bad<name"), b"x").is_err(), "illegal char must fail");
    fs::remove_dir_all(dir).unwrap();
}

/// 验证 5：符号链接 —— 创建特权与逃逸风险。
///
/// Windows 需要开发者模式或管理员权限创建 symlink；非特权环境返回错误。
/// 若环境允许创建，验证穿越防护必须拒绝"接收目录内链接指向外部"的场景。
#[test]
fn test_symlink_privilege_and_escape() {
    let dir = tmp_dir("symlink");
    let target_file = dir.join("real.txt");
    fs::write(&target_file, b"real").unwrap();
    let link = dir.join("link_to_file.txt");
    match std::os::windows::fs::symlink_file(&target_file, &link) {
        Ok(()) => {
            println!("  [info] symlink creation allowed (dev mode / admin)");
            // 逃逸验证：接收目录内符号链接指向外部 —— 校验必须检测
            let escaped = dir.join("escape");
            let _ = std::os::windows::fs::symlink_dir(&dir.parent().unwrap(), &escaped);
            if escaped.exists() {
                println!("  [info] dir symlink out of receive dir created — transfer layer MUST reject pre-existing symlinks in target dir");
            }
        }
        Err(e) => println!("  [info] symlink creation denied (expected without dev mode): {e}"),
    }
    fs::remove_dir_all(dir).unwrap();
}

/// 验证 6：顺序写吞吐基线（Spike F 本地 I/O 部分）—— 512 MiB 顺序写+读。
#[test]
fn test_sequential_io_throughput() {
    let dir = tmp_dir("io");
    let p = dir.join("big.bin");
    let size = 512 * 1024 * 1024usize;
    let buf = vec![0xA5u8; 1024 * 1024];
    let t = Instant::now();
    {
        let mut f = fs::File::create(&p).unwrap();
        let mut written = 0;
        while written < size {
            f.write_all(&buf).unwrap();
            written += buf.len();
        }
        f.sync_all().unwrap();
    }
    let wt = t.elapsed().as_secs_f64();
    let t = Instant::now();
    {
        let mut f = fs::File::open(&p).unwrap();
        let mut rb = vec![0u8; 1024 * 1024];
        let mut read = 0;
        while read < size {
            let n = std::io::Read::read(&mut f, &mut rb).unwrap();
            if n == 0 {
                break;
            }
            read += n;
        }
    }
    let rt = t.elapsed().as_secs_f64();
    println!(
        "  [perf] write {} MiB in {wt:.2}s = {:.0} MiB/s; read in {rt:.2}s = {:.0} MiB/s",
        size / 1024 / 1024,
        size as f64 / wt / 1024.0 / 1024.0,
        size as f64 / rt / 1024.0 / 1024.0,
    );
    fs::remove_dir_all(dir).unwrap();
}
