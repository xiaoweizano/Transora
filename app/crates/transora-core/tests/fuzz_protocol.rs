//! 协议健壮性：随机/畸形输入不得 panic（错误边界约束）。
//!
//! 覆盖 `protocol::decode`、`protocol::validate_manifest`、发现包解析。
//! 本测试为确定性伪随机（固定种子），可复现。

use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

use transora_core::connectivity::discovery;
use transora_core::protocol::{self, ManifestFile, ProtocolMessage};

fn fuzz_bytes_never_panics(seed: u64, cases: usize) {
    let mut rng = StdRng::seed_from_u64(seed);
    for _ in 0..cases {
        let len = rng.random_range(0..512);
        let bytes: Vec<u8> = (0..len).map(|_| rng.random()).collect();
        // 结果无所谓，只要不 panic
        let _ = protocol::decode(&bytes);
    }
}

#[test]
fn random_bytes_decode_never_panics() {
    fuzz_bytes_never_panics(0xA11CE, 2000);
    fuzz_bytes_never_panics(0xBEEF, 2000);
}

#[test]
fn truncated_and_malformed_json_decode() {
    // 截断的合法 JSON
    let mut rng = StdRng::seed_from_u64(7);
    for _ in 0..500 {
        let cut = rng.random_range(0..20);
        let s = r#"{"t":"Ack","v":{"accept":true,"reason":null,"resume":[]}}"#;
        let bytes = &s.as_bytes()[..cut.min(s.len())];
        let _ = protocol::decode(bytes);
    }
    // 嵌套垃圾
    for s in [
        r#"{"t":"Unknown"}"#,
        r#"{"t":"Ack","v":{"accept":"yes"}}"#,
        r#"{"t":"Manifest","v":{"protocol_version":99999999999999999999,"task_id":null,"files":{}}}"#,
        r#"{"t":[1,2,3],"v":"x"}"#,
        r#"null"#,
        r#"[]"#,
    ] {
        let _ = protocol::decode(s.as_bytes());
    }
}

#[test]
fn validate_manifest_never_panics_on_hostile_files() {
    let names = [
        "",
        ".",
        "..",
        "a/b/../../c",
        "/etc/passwd",
        "C:\\Windows\\evil",
        "con",
        "CON.txt",
        "nul.tar",
        "a\u{0}b",
        "a\u{202e}exe.txt", // 方向覆盖字符（仅要求不 panic 且按字符检查处理）
    ];
    let long_emoji = "😀".repeat(300);
    let names: Vec<&str> = names
        .iter()
        .copied()
        .chain(std::iter::once(long_emoji.as_str()))
        .collect();
    for n in names {
        let f = ManifestFile {
            name: n.into(),
            size: u64::MAX,
            sha256: "zz".into(),
        };
        let _ = protocol::validate_manifest(1, &[f], 1024, 1024);
    }
    // 极端数量
    let many: Vec<ManifestFile> = (0..2000)
        .map(|i| ManifestFile {
            name: format!("f{i}"),
            size: 0,
            sha256: "00".repeat(32),
        })
        .collect();
    assert!(protocol::validate_manifest(1, &many, protocol::MAX_FILES_PER_TASK, u64::MAX).is_err());
}

#[test]
fn discovery_parser_never_panics_on_junk() {
    let mut rng = StdRng::seed_from_u64(42);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    for _ in 0..2000 {
        let len = rng.random_range(0..1500);
        let bytes: Vec<u8> = (0..len).map(|_| rng.random()).collect();
        let _ = discovery::parse_announce(&bytes, now);
    }
    // 正确魔数但其余全随机
    for _ in 0..500 {
        let mut bytes = discovery::MAGIC.to_vec();
        let rest_len = rng.random_range(0..400);
        bytes.extend((0..rest_len).map(|_| rng.random::<u8>()));
        let _ = discovery::parse_announce(&bytes, now);
    }
}

#[test]
fn roundtrip_survives_unicode_and_edge_values() {
    let msg = ProtocolMessage::Manifest {
        protocol_version: u32::MAX,
        task_id: "任务-🦫".into(),
        files: vec![ManifestFile {
            name: "目录/文件 🦫.bin".into(),
            size: u64::MAX,
            sha256: "ff".repeat(32),
        }],
    };
    let bytes = protocol::encode(&msg).unwrap();
    let back = protocol::decode(&bytes[4..]).unwrap();
    assert_eq!(msg, back);
}
