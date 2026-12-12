# Transora

跨平台、跨网络的点对点文件传输工具 — **Files Move Freely.**

品牌角色：Capy（水豚信使）。当前状态：**V1.0–V1.5 功能与代码完成，GitHub CI 全绿（7/7 job）**
（Windows 实机开发验证；macOS/Linux、浏览器、Android 的构建与测试已在 CI 验证，实机验收待设备）。

## 仓库结构

```
├── CLAUDE.md, CHANGELOG.md  # Claude Code 执行总指引 / 里程碑变更日志
├── docs/
│   ├── planning/            # 产品与工程规划文档 01~11（事实来源）
├── docs/
│   ├── adr/                 # ADR-0001~0005（基线/网络栈/身份/Tauri/签名更新）
│   ├── reports/             # 仓库审查、Spike A/B/C/D/E/F、Phase 2、V1.0 验收自查
│   ├── design/              # V2.0 控制面设计稿 + Go PoC 说明
│   ├── protocol.md          # 传输协议 v1 + v2（多流并发）与浏览器会话
│   ├── threat-model.md      # STRIDE 威胁模型
│   ├── relay-deployment.md  # 自托管 Relay 部署
│   ├── release-process.md   # 签名/公证/自动更新发布流程
│   ├── testing-manual.md    # 双设备实测手册
│   └── HANDOFF.md           # 移交清单（外部条件触发的工作）
├── control-plane/           # V2.0 控制面 PoC（Go，标准库零依赖）
├── poc/                     # Phase 0 技术验证（iroh/quinn/fs/wasm/uniffi）
└── app/
    ├── crates/transora-core # 平台无关核心（身份/发现/配对/传输 v1+v2/存储）
    ├── crates/transora-ffi  # UniFFI 层（Android 复用；独立 crate，见 HANDOFF）
    ├── crates/transora-cli  # CLI 开发者预览
    ├── src-tauri/           # Tauri 2 桌面壳（托盘/单实例/浏览器会话/设备组）
    ├── ui/                  # React + TypeScript
    ├── browser/             # Web 客户端页面（wasm 由 CI 构建）
    └── android/             # Kotlin + Compose（CI 构建 APK）
```

## 功能现状

| 版本 | 内容 | 状态 |
|---|---|---|
| V1.0 桌面 | 身份/发现/配对/传输/文件夹/拖放/冲突策略/续传/取消/重试/历史/设置/托盘/单实例/NSIS | ✅ 功能完成 |
| V1.1 浏览器 | 一次性邀请、会话撤销/过期、双向传输、大文件分块流式收发（FSA 落盘）、能力检测 | ✅ 代码完成（wasm 由 CI 构建） |
| V1.2 Android | Compose 客户端、二维码配对（生成+扫码）、前台传输服务、深链、保存到下载 | ✅ 工程完成（CI 构建 APK） |
| V1.5 | 读/写流水线（60.1 MiB/s）、协议 v2 多流并发（64.2 MiB/s）、别名/收藏/设备组/历史导出、CLI、Relay 部署文档 | ✅ 基本完成 |
| V2.0 | 控制面设计稿 + Go PoC（组织/设备审批/策略拉取）；客户端策略模块（缓存/拉取/本地强制，未纳管放行） | 🧪 预研 |

## 构建与测试

前置：Rust 1.85+、Node 22+；Windows 打包需 NSIS；Android 需 SDK/NDK（CI 已配置）。

```bash
cd app && cargo test --workspace        # 78/78
cd app/ui && npm install && npm run build
npx @tauri-apps/cli build --bundles nsis
cargo run -p transora-core --example bench --release -- 512   # 性能基准
cargo run -p transora-core --example bench_many --release      # 100 文件并发基准
cd control-plane && go test ./...        # 控制面 PoC（CI 验证）
```

质量门禁：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、
`cargo deny check`（app/）、`cargo audit`。

## CI（推送 GitHub 后生效）

| Job | 内容 |
|---|---|
| `test` | 三平台（win/mac/linux）fmt + clippy + test + cargo-deny + release build |
| `wasm-browser-spike` | iroh wasm 构建 + wasm-bindgen 生成 Web 客户端 pkg |
| `uniffi-android-spike` | UniFFI 导出 + Kotlin 绑定生成 |
| `android-build` | NDK 交叉编译 + 绑定 + Gradle APK |
| `control-plane-poc` | Go vet/test + HTTP 冒烟 |
| `build-windows-installer` | tag 触发 NSIS 安装包 |

## 已知限制

- 双设备实机验收待设备（手册：`docs/testing-manual.md`）
- 企业 DLP 环境阻塞本机 clang/Go/askama 路径构建（CI 兜底；`docs/HANDOFF.md` 有 IT 沟通要点）
- 自动更新/代码签名待发布决策（`docs/release-process.md`）
- 浏览器/Android 浏览器实测待 CI 产物 + 设备

## 规划文档导航

1. `docs/planning/01_PRODUCT_OVERVIEW.md` 产品愿景与范围
2. `docs/planning/02_REQUIREMENTS.md` 功能与非功能需求
3. `docs/planning/03_ARCHITECTURE.md` 架构与候选技术
4. `docs/planning/04_NETWORKING_AND_PROTOCOL.md` 网络与协议设计
5. `docs/planning/05_SECURITY_AND_PRIVACY.md` 威胁模型与安全边界
6. `docs/planning/06_UX_UI_BRAND.md` 交互与品牌
7. `docs/planning/07_ROADMAP_V1_TO_V2.md` 路线图（含进度状态）
8. `docs/planning/08_WORK_BREAKDOWN.md` 任务拆分
9. `docs/planning/09_ACCEPTANCE_CRITERIA.md` 验收标准
10. `docs/planning/10_DEPLOYMENT_AND_OPERATIONS.md` 部署运维
11. `docs/planning/11_TECH_SPIKES.md` 技术验证
12. `CLAUDE.md` 执行总指引