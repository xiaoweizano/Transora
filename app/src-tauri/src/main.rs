//! Transora 桌面壳入口。
//!
//! 壳只做桥接：身份/传输/存储逻辑都在 transora-core。
//! 网络层（iroh）集成逐步迁入 `connectivity` 模块（Phase 1 进行中）。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    app_lib::run();
}

/// 独立库（便于集成测试与移动端复用入口结构）。
pub mod app_lib {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use serde::Serialize;
    use tauri::Manager;

    /// 应用状态：设备身份 + 本地数据库路径。
    pub struct AppState {
        pub identity: transora_core::identity::DeviceIdentity,
        pub db_path: PathBuf,
        pub receive_dir: PathBuf,
        _state_guard: Mutex<()>,
    }

    impl AppState {
        pub fn identity_info(&self) -> IdentityInfo {
            IdentityInfo {
                device_id: self.identity.device_id().to_string(),
                display_name: self.identity.display_name().to_string(),
                fingerprint: self.identity.fingerprint(),
                protocol_version: transora_core::PROTOCOL_VERSION,
            }
        }
    }

    #[derive(Debug, Serialize)]
    pub struct IdentityInfo {
        pub device_id: String,
        pub display_name: String,
        pub fingerprint: String,
        pub protocol_version: u32,
    }

    /// 解析应用数据目录（%APPDATA%/Transora 等）。
    fn data_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
        let dir = app
            .path()
            .app_data_dir()
            .map_err(|e| format!("无法确定数据目录: {e}"))?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建数据目录: {e}"))?;
        Ok(dir)
    }

    pub fn run() {
        tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| "info".into()),
            )
            .init();

        tauri::Builder::default()
            .plugin(tauri_plugin_dialog::init())
            .plugin(tauri_plugin_fs::init())
            .plugin(tauri_plugin_clipboard_manager::init())
            .setup(|app| {
                let dir = data_dir(app.handle()).map_err(std::io::Error::other)?;
                // 身份：加载或生成
                let identity = match transora_core::identity::DeviceIdentity::load_from_dir(&dir)? {
                    Some(id) => id,
                    None => {
                        let hostname = hostname_of();
                        let id = transora_core::identity::DeviceIdentity::generate(hostname);
                        id.save_to_dir(&dir)?;
                        id
                    }
                };
                let receive_dir = dir.join("received");
                std::fs::create_dir_all(&receive_dir)?;
                let db_path = dir.join("transora.db");
                // 启动即应用迁移（失败则启动失败，明确报错）
                let _conn = transora_core::store::open(&db_path)?;
                tracing::info!("Transora 启动完成，数据目录: {}", dir.display());
                app.manage(AppState {
                    identity,
                    db_path,
                    receive_dir,
                    _state_guard: Mutex::new(()),
                });
                Ok(())
            })
            .invoke_handler(tauri::generate_handler![
                get_identity,
                get_receive_dir,
            ])
            .run(tauri::generate_context!())
            .expect("Transora 启动失败");
    }

    fn hostname_of() -> String {
        std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "Transora 设备".into())
    }

    /// 返回设备身份信息（UI 首页展示）。
    #[tauri::command]
    fn get_identity(state: tauri::State<AppState>) -> IdentityInfo {
        state.identity_info()
    }

    /// 返回当前接收目录。
    #[tauri::command]
    fn get_receive_dir(state: tauri::State<AppState>) -> String {
        state.receive_dir.display().to_string()
    }
}
