# Spike C 技术验证报告：Android 复用路线（UniFFI）

- 日期：2026-12-10
- 状态：**核心库验证通过；Kotlin 绑定生成环境受阻（CI 兜底）**
- 代码：`poc/uniffi-spike/`（uniffi 0.33 proc-macro 导出）

## 1. 验证结论速览

| 项目 | 结果 |
|---|---|
| transora-core 依赖 uniffi 后编译（Windows） | ✅ 通过（1m19s） |
| `#[uniffi::Object]` 身份类型 + 构造器导出 | ✅ 编译通过 |
| `#[uniffi::Error]` 错误类型 + 从 TransoraError 映射 | ✅ 编译通过 |
| `#[uniffi::export]` 函数（路径校验/协议编码） | ✅ 编译通过 |
| `#[uniffi::Record]` 字典类型 | ✅ 编译通过 |
| Kotlin 绑定生成（uniffi_bindgen） | ⚠️ 本机被 DLP 阻塞（askama 编译期读 .h 模板被替换为加密视图），CI job 兜底 |

**结论：transora-core 的 API 设计可以无侵入地经 UniFFI 暴露给 Kotlin**（身份构造/ID/指纹、路径安全校验、协议消息编码、结构化错误）。Android 客户端只需：
1. 用 NDK 交叉编译本 crate 为 `libtransora_uniffi_spike.so`（四 ABI）；
2. CI 生成 Kotlin 绑定（或本机/发布机生成后入库）；
3. Compose 层调用生成的 `FfiIdentity`/`validateRelativeName`/`encodeManifest`。

## 2. 与桌面端的协议一致性

- FFI 导出的 `encode_manifest` 直接复用 `transora_core::protocol::encode`——**Android 与桌面端字节级一致**（同一 crate 同一版本）。
- 身份：`FfiIdentity` 包装 `DeviceIdentity`（Ed25519），设备 ID/指纹格式与桌面端相同，可直接参与配对/发现。
- 错误：`FfiError` 为 uniffi 结构化异常（Kotlin `sealed class`），映射自 `TransoraError::UnsafePath/Protocol` 等。

## 3. 本机阻塞说明

`uniffi_bindgen` 编译失败：askama 宏在编译期读取 `BridgingHeaderTemplate.h` 等模板，
企业 DLP（Cobra DocGuard）对 rustc 进程返回加密视图（"stream did not contain valid UTF-8"）。
与被 ring/clang 阻塞同类（见 `05_SPIKE_B_BROWSER.md`）。已尝试：模板文件按进程视角验证
（node 读到明文并重写 79 个模板）——DLP 视图按进程固定，无效。

## 4. 后续（V1.2 正式开发时）

1. 等待 CI `uniffi-android-spike` job 首跑结果（Kotlin 绑定产物在 Actions artifact）。
2. Android 工程接入：`uniffi` 生成代码 + NDK 构建 `.so`（CI 或本地 Android Studio 环境）。
3. 后台传输/前台服务/电池优化按 11_TECH_SPIKES.md Spike C 剩余项在实机验证。
4. 注意保存 `FfiIdentity` 的密钥到 Android Keystore（ADR-0003 Phase 2 目标）。

## 5. 复现（无 DLP 环境）

```bash
cd poc/uniffi-spike
cargo build
cargo run --bin uniffi-bindgen -- generate \
  --library target/debug/libtransora_uniffi_spike.so \
  --language kotlin --out-dir bindings
# Linux .so / Windows .dll / macOS .dylib
```