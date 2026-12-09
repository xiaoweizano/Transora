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
        self.secret.public().into()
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

    /// 将身份保存到文件（私钥，0600 权限；Windows 下 ACL 由默认继承提供）。
    pub fn save_to_dir(&self, dir: &Path) -> Result<PathBuf> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join("identity.key");
        let bytes = self.secret.to_bytes();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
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
        if bytes.len() != 32 {
            return Err(TransoraError::Config("身份密钥文件损坏".into()));
        }
        let arr: [u8; 32] = bytes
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
