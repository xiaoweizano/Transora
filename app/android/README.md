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

- **实机验证**：后台传输、电池优化、网络切换、不同厂商 ROM（11_TECH_SPIKES Spike C）
- 前台传输通知已接入（TransferForegroundService, dataSync）；实际后台可靠性仍需实机验证
- 二维码：内置生成（配对码卡片显示）+ 扫码配对（ZXing ScanContract）
- 深链：`transora://join` 提示浏览器打开；`transora:pair?d=&c=` 自动发起配对；
  onNewIntent 深链经待处理变量投递（正式实现建议 Flow/Event 总线）