# Transora Android 客户端（V1.2）

Kotlin + Jetpack Compose 客户端，核心能力经 **UniFFI** 复用 `app/crates/transora-core`
（与桌面端同一身份体系、同一传输协议）。

## 结构

```
app/android/
├── settings.gradle.kts / build.gradle.kts / gradle.properties
└── app/
    ├── build.gradle.kts
    └── src/main/
        ├── AndroidManifest.xml
        ├── java/app/transora/android/
        │   ├── MainActivity.kt        # Compose UI（设备/配对/发送/接收确认）
        │   └── TransoraViewModel.kt   # FFI 封装 + 事件轮询
        ├── uniffi/                    # UniFFI 生成的 Kotlin 绑定（构建时生成，勿提交）
        └── jniLibs/<abi>/             # Rust .so（cargo-ndk 构建，勿提交）
```

## 构建（需要 Android SDK + NDK，本机环境受限时由 CI 执行）

```bash
# 1. Rust 交叉编译（四 ABI 起步先做 arm64-v8a）
rustup target add aarch64-linux-android
cargo install cargo-ndk
cd app
cargo ndk -t arm64-v8a -o android/app/src/main/jniLibs build -p transora-ffi --release

# 2. 生成 Kotlin 绑定
cargo run -p transora-ffi --bin uniffi-bindgen -- generate \
  --library target/aarch64-linux-android/release/libtransora_ffi.so \
  --language kotlin --out-dir android/app/src/main/uniffi

# 3. Gradle 构建
cd android
gradle assembleDebug
```

CI：`.github/workflows/ci.yml` 的 `android-build` job 完成上述全流程并上传 APK。

## 功能（V1.2 首版）

- 设备身份（与桌面端相同的 Ed25519 指纹可核验）
- 局域网发现（签名广播）、6 位码配对、设备撤销
- 发送文件（系统文件选择器 SAF；content URI 复制到缓存后交给核心层）
- 接收确认（弹窗；覆盖/重命名/拒绝）、SHA-256 校验、断点续传（协议层自动）
- 传输进度、历史
- 邀请链接 `transora://join?t=…` 可由系统打开（清单已注册，页面路由待接）

## 限制 / 待办

- **实机验证**：后台传输、前台服务通知、电池优化、网络切换（11_TECH_SPIKES Spike C）
- 前台传输通知（Foreground Service）首版未接入——传输期间需保持应用前台
  并已按需求在 UI 中明示（不伪装后台能力）
- 二维码配对（当前为设备列表内输入码；二维码列为后续）
- 邀请链接深链路由（`transora://join` 已注册 intent-filter，页面处理待接）