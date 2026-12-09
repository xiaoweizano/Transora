# Spike B 技术验证报告：浏览器（wasm）兼容性

- 日期：2026-12-09
- 状态：**环境受限（结论部分）**；路线与风险已明确
- 代码：`poc/browser-wasm/`（iroh wasm 构建 spike）

## 1. 验证目标与执行过程

目标（11_TECH_SPIKES.md Spike B）：iroh 能否编译到浏览器；浏览器端能否仅经 Relay 建立加密连接；浏览器端身份能否与桌面端互通。

执行过程与已确认事实：

| 步骤 | 结果 |
|---|---|
| iroh 1.6 源码结构 | 确认有完整 `wasm_browser` 分支（wasm-bindgen 依赖、relay WebSocket 客户端、socket/endpoint 适配） |
| 安装 `wasm32-unknown-unknown` | 成功（注意：本机 rustc 为独立安装，wasm std 位于 rustup 工具链，需将 rustup toolchain bin 前置 PATH 或直接使用其 cargo） |
| 添加 `getrandom/wasm_js` | 必要（iroh 官方 wasm 依赖配置同步要求，否则 getrandom 在 wasm 下无源） |
| 编译 iroh 依赖树 | 推进到 `ring`（CryptoProvider） |
| `ring` 的 wasm 编译 | 失败：需要 clang 编译其 C 源码（curve25519.c 等） |
| 安装 LLVM/clang 23.1.7 | 成功 |
| clang 编译普通 wasm 文件 | **成功**（`clang --target=wasm32-unknown-unknown -c` 通过） |
| clang 编译 ring 源文件 | **失败**：文件内容在 clang 视角被替换为 `<E-SafeNet LOCK>` 加密视图（od/cat 读到明文，clang 读到密文） |

## 2. 根因

本机安装了企业数据防泄漏客户端 **Cobra DocGuard（E-SafeNet）**（`C:\Program Files\esafenet\cobra docguard client`，任务栏常驻）。其进程级文件保护策略：对未获授权的进程（此处为 clang）在打开受管文件时返回加密视图。`ring` 的 C 源码编译因此失败。

证据：clang 的报错首行直接是 `b<U+0014>...E-SafeNet<U+0000>...LOCK...</...>` 二进制头，而 `od -c` 读同一文件显示正常 C 注释。

这是**企业安全环境限制**，不是 iroh/浏览器路线本身不可行。

## 3. 支持该结论的旁证

- iroh 1.6 的 `wasm_browser` 分支在源码中完整存在（`src/lib.rs`、`endpoint.rs`、`socket.rs` 等 23 处 `#[cfg(wasm_browser)]` 分支），iroh 官方维护该目标。
- iroh 的 relay 客户端在 wasm 上使用 WebSocket（`iroh-relay/src/client.rs`：`Dialing relay by websocket`），与波音器环境无关。
- 依赖链到 `ring` 之前全部通过，未出现 API 层无法编译的问题。

## 4. 决策与后续

**ADR-0002 中 V1.1 浏览器路线保持"待实测"，不改写为事实。** 具体：

1. 需要一个“clang 可读 crate 源”的构建环境：
   - 在个人设备/CI（GitHub Actions ubuntu-latest，无企业 DLP）上完成 wasm 构建验证 —— **CI 路径不受本机 DLP 限制**，是最可行的下一步；
   - 或请 IT 将 `clang.exe` / `cargo` / `rustc` 加入 DLP 白名单（企业策略行为，需用户/IT 决定）。
2. 若 CI 验证通过，V1.1 的架构可按：浏览器 wasm（iroh wasm target，仅 Relay/WebSocket）+ 桌面端不变，复用同一 ALPN 与协议语义。
3. 若 wasm 路线在 CI 上仍有阻塞（例如新增特定 C 依赖），回退方案：桌面↔浏览器经“桌面代理会话”（桌面端作为中继/协议转换）或 WebRTC + 自定义信令 —— 成本与安全模型需重新评估。

## 5. 对 V1.0 的影响

**无。** V1.0 为桌面端，不依赖 wasm 目标；现有 47/47 测试、桌面打包与全部功能不受影响。

## 6. 复现（在无 DLP 干扰的环境）

```bash
rustup target add wasm32-unknown-unknown
apt-get install -y clang            # Linux；或安装 LLVM
cd poc/browser-wasm
cargo build --release --target wasm32-unknown-unknown
wasm-bindgen --target web --out-dir pkg target/wasm32-unknown-unknown/release/transora_browser_spike.wasm
```