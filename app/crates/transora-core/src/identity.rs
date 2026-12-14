//! 设备身份：每台设备一对 Ed25519 密钥，公钥即设备 ID。
//!
//! 安全边界（ADR-0003）：
//! - 私钥仅存本地，V1.0 以 0600 落盘，OS 安全存储加密列为 Phase 2；
//! - 公钥指纹供用户核验（z-base-32 前 8 组 + 分隔符展示）；
//! - 身份模块不产生网络请求，密钥来源由调用方注入。

use std::fmt;
use std::path::{Path, PathBuf};

use crate::error::{Result, TransoraError};
use iroh::SecretKey;

/// 设备身份。
#[derive(Clone)]
pub struct DeviceIdentity {
    secret: SecretKey,
    display_name: String,
}

impl DeviceIdentity {
    /// 生成新设备身份（首次启动时调用）。
    pub fn generate(display_name: impl Into<String>) -> Self {
        Self {
            secret: SecretKey::generate(),
            display_name: display_name.into(),
        }
    }

    /// 从已保存的密钥恢复身份。
    pub fn from_secret_key(secret: SecretKey, display_name: impl Into<String>) -> Self {
        Self {
            secret,
            display_name: display_name.into(),
        }
    }

    pub fn secret_key(&self) -> &SecretKey {
        &self.secret
    }

    /// 设备 ID（公钥，作为网络端点标识）。
    pub fn device_id(&self) -> iroh::EndpointId {
        self.secret.public()
    }

    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    /// 公钥指纹，供用户核验的短字符串（z-base-32，8 组 × 5 字符）。
    pub fn fingerprint(&self) -> String {
        let s = self.device_id().to_string();
        // EndpointId 的 Display 为 z-base-32（52 字符），按 5 字符分组取前 8 组
        let chars: Vec<char> = s.chars().take(40).collect();
        chars
            .chunks(5)
            .map(|c| c.iter().collect::<String>())
            .collect::<Vec<_>>()
            .join("-")
    }

    /// 将身份保存到文件。
    /// Windows：私钥经 DPAPI（用户作用域）加密后落盘（KEY_FILE_MAGIC 头），
    /// 其他用户/机器无法解开——ADR-0003 Phase 2 的 OS 安全存储目标。
    /// 其他平台：明文 0600 权限。
    pub fn save_to_dir(&self, dir: &Path) -> Result<PathBuf> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join("identity.key");
        let raw = self.secret.to_bytes();
        let (bytes, _protected) = protect_key_bytes(&raw);
        // Unix：以 0600 创建（先建后 chmod 会有短暂的可读窗口）
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&path)?;
            f.write_all(&bytes)?;
        }
        #[cfg(not(unix))]
        std::fs::write(&path, bytes)?;
        let meta_path = dir.join("identity.json");
        let meta = serde_json::json!({
            "display_name": self.display_name,
            // 不记录指纹以外的任何设备元数据（隐私原则：最小化）
            "fingerprint": self.fingerprint(),
        });
        std::fs::write(&meta_path, meta.to_string())?;
        Ok(path)
    }

    /// 从目录加载身份；不存在时返回 None（由调用方决定是否生成）。
    pub fn load_from_dir(dir: &Path) -> Result<Option<Self>> {
        let path = dir.join("identity.key");
        if !path.exists() {
            return Ok(None);
        }
        let bytes = std::fs::read(&path)?;
        let raw = unprotect_key_bytes(&bytes)?;
        if raw.len() != 32 {
            return Err(TransoraError::Config("身份密钥文件损坏".into()));
        }
        let arr: [u8; 32] = raw
            .try_into()
            .map_err(|_| TransoraError::Config("身份密钥文件损坏".into()))?;
        let secret = SecretKey::from_bytes(&arr);
        let display_name = std::fs::read_to_string(dir.join("identity.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|v| v["display_name"].as_str().map(str::to_string))
            .unwrap_or_else(|| "Transora 设备".to_string());
        Ok(Some(Self::from_secret_key(secret, display_name)))
    }
}

/// 密钥文件魔数（Windows DPAPI 加密格式标识）。
const KEY_FILE_MAGIC: &[u8; 8] = b"TRSKDP01";

/// 平台化私钥保护：Windows 用 DPAPI（用户作用域），其余平台直通。
/// 返回 (落盘字节, 是否已加密)。
///
/// 同时用于企业控制面凭证（设备 token）的保护存储。
pub fn protect_key_bytes(raw: &[u8]) -> (Vec<u8>, bool) {
    #[cfg(windows)]
    {
        match keyprotect::protect(raw) {
            Ok(cipher) => {
                let mut out = KEY_FILE_MAGIC.to_vec();
                out.extend_from_slice(&cipher);
                (out, true)
            }
            Err(_e) => {
                tracing::warn!(error_kind = "io", "DPAPI 加密失败，退回明文 0600 存储");
                (raw.to_vec(), false)
            }
        }
    }
    #[cfg(not(windows))]
    {
        (raw.to_vec(), false)
    }
}

/// 平台化私钥还原：识别魔数（Windows DPAPI）或旧明文格式。
///
/// 同时用于企业控制面凭证（设备 token）的保护存储。
pub fn unprotect_key_bytes(stored: &[u8]) -> Result<Vec<u8>> {
    if stored.starts_with(KEY_FILE_MAGIC) {
        #[cfg(windows)]
        {
            keyprotect::unprotect(&stored[KEY_FILE_MAGIC.len()..]).map_err(|e| {
                TransoraError::Config(format!("身份密钥解密失败（是否换用户登录？）: {e}"))
            })
        }
        #[cfg(not(windows))]
        {
            let _ = stored;
            Err(TransoraError::Config("加密密钥文件仅支持 Windows".into()))
        }
    } else {
        // 旧明文格式（兼容旧版本身份文件）
        Ok(stored.to_vec())
    }
}

/// Windows DPAPI（用户作用域）封装。
#[cfg(windows)]
mod keyprotect {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr() as *mut u8,
        }
    }

    /// 加密（用户作用域；CRYPTPROTECT_UI_FORBIDDEN：无 UI 弹窗）。
    pub fn protect(data: &[u8]) -> std::io::Result<Vec<u8>> {
        unsafe {
            let mut out = CRYPT_INTEGER_BLOB {
                cbData: 0,
                pbData: std::ptr::null_mut(),
            };
            CryptProtectData(
                &blob(data),
                windows::core::PCWSTR::null(),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
            .map_err(|e| std::io::Error::other(e.message()))?;
            let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            let _ = LocalFree(Some(HLOCAL(out.pbData as *mut _)));
            Ok(bytes)
        }
    }

    /// 解密。
    pub fn unprotect(data: &[u8]) -> std::io::Result<Vec<u8>> {
        unsafe {
            let mut out = CRYPT_INTEGER_BLOB {
                cbData: 0,
                pbData: std::ptr::null_mut(),
            };
            CryptUnprotectData(
                &blob(data),
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
            .map_err(|e| std::io::Error::other(e.message()))?;
            let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            let _ = LocalFree(Some(HLOCAL(out.pbData as *mut _)));
            Ok(bytes)
        }
    }
}

impl fmt::Debug for DeviceIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Debug 输出不得包含私钥（日志脱敏约束）
        f.debug_struct("DeviceIdentity")
            .field("device_id", &self.device_id().to_string())
            .field("display_name", &self.display_name)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_produces_stable_identity() {
        let id = DeviceIdentity::generate("测试机");
        let id2 = id.clone();
        assert_eq!(id.device_id().to_string(), id2.device_id().to_string());
        assert_eq!(id.display_name(), "测试机");
    }

    #[test]
    fn fingerprint_is_grouped_and_short() {
        let id = DeviceIdentity::generate("a");
        let fp = id.fingerprint();
        let groups: Vec<&str> = fp.split('-').collect();
        assert_eq!(groups.len(), 8, "8 组");
        for g in &groups {
            assert_eq!(g.chars().count(), 5, "每组 5 字符");
        }
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let id = DeviceIdentity::generate("往返测试");
        let orig = id.device_id().to_string();
        id.save_to_dir(dir.path()).unwrap();

        let loaded = DeviceIdentity::load_from_dir(dir.path()).unwrap().unwrap();
        assert_eq!(loaded.device_id().to_string(), orig);
        assert_eq!(loaded.display_name(), "往返测试");

        // Debug 不得泄露私钥
        let dbg = format!("{:?}", id);
        assert!(!dbg.contains(&hex::encode(id.secret_key().to_bytes())));
    }

    #[test]
    fn legacy_plaintext_key_still_loads() {
        // 旧版明文格式（32 字节裸密钥）必须兼容加载
        let dir = tempfile::tempdir().unwrap();
        let legacy = [42u8; 32];
        std::fs::write(dir.path().join("identity.key"), legacy).unwrap();
        std::fs::write(
            dir.path().join("identity.json"),
            r#"{"display_name":"旧版设备"}"#,
        )
        .unwrap();
        let loaded = DeviceIdentity::load_from_dir(dir.path()).unwrap().unwrap();
        // 旧的 32 字节裸密钥恢复后的公钥应与逐字节相同
        let expected = DeviceIdentity::from_secret_key(iroh::SecretKey::from_bytes(&legacy), "x");
        assert_eq!(
            loaded.device_id(),
            expected.device_id(),
            "旧明文身份必须兼容"
        );
        assert_eq!(loaded.display_name(), "旧版设备");
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_protected_file_is_not_plaintext() {
        let dir = tempfile::tempdir().unwrap();
        let id = DeviceIdentity::generate("DPAPI测试");
        id.save_to_dir(dir.path()).unwrap();
        let stored = std::fs::read(dir.path().join("identity.key")).unwrap();
        assert!(stored.starts_with(super::KEY_FILE_MAGIC), "应有加密魔数头");
        // 加密文件中不得出现明文密钥字节
        assert!(
            !stored
                .windows(8)
                .any(|w| w == &id.secret_key().to_bytes()[..8]),
            "密钥明文片段不得出现在加密文件中"
        );
        let loaded = DeviceIdentity::load_from_dir(dir.path()).unwrap().unwrap();
        assert_eq!(loaded.device_id(), id.device_id());
    }

    #[test]
    fn load_missing_returns_none() {
        let dir = tempfile::tempdir().unwrap();
        assert!(DeviceIdentity::load_from_dir(dir.path()).unwrap().is_none());
    }

    #[test]
    fn corrupt_key_file_is_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("identity.key"), b"short").unwrap();
        assert!(DeviceIdentity::load_from_dir(dir.path()).is_err());
    }
}
