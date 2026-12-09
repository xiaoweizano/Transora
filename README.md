# Transora

跨平台、跨网络的点对点文件传输工具 — **Files Move Freely.**

品牌角色：Capy（水豚信使）。当前阶段：**V1.0 桌面端开发完成**（Windows 实机验证；macOS/Linux 待 CI/实机）。

## 仓库结构

```
├── 01_~11_*.md, CLAUDE.md   # 产品与工程规划（事实来源）
├── docs/
│   ├── adr/                 # 架构决策记录（网络栈/密码学/框架/基线）
│   ├── reports/             # 仓库审查、Spike A~F 验证报告、环境备忘
│   └── protocol.md          # 传输协议 v1（与实现同步）
├── poc/                     # Phase 0 技术验证（iroh/quinn/fs/wasm）
└── app/                     # V1.0 正式工程
    ├── crates/transora-core # 平台无关核心（身份/发现/配对/传输/存储）
    ├── src-tauri/           # Tauri 2 桌面壳
    └── ui/                  # React + TypeScript 前端
```

## 功能现状（V1.0）

- 设备身份（Ed25519 公钥即设备 ID，指纹核验）
- 局域网发现（UDP 广播 + 签名验证 + 防重放）、6 位配对码（限速防猜测）
- 点对点传输（iroh QUIC，连接即认证；Relay 兜底，仅转发加密流量）
- 文件/文件夹递归发送（保留目录结构，跳过符号链接）、拖放发送
- 接收确认（60 秒超时默认拒绝）、覆盖确认 / 自动重命名 / 拒绝
- SHA-256 完整性校验、`.part` 原子落盘
- 断点续传（中断保留进度，重试自动续传；跨会话重试）
- 传输历史、取消、重试、系统托盘驻留、单实例锁
- NSIS 安装包（`app/target/release/bundle/nsis/`）

## 构建与测试

前置：Rust 1.85+、Node 22+。Windows 打包需要 NSIS（tauri-cli 自动下载）与 WebView2。

```bash
# 核心测试（平台无关）
cd app && cargo test -p transora-core

# 桌面应用（开发模式）
cd app/ui && npm install && npm run build && cd ..
npx @tauri-apps/cli build --bundles nsis    # 打包
./target/debug/transora-app.exe              # 运行（或安装包安装后运行）

# 性能基准 / 传输链路驱动
cargo run -p transora-core --example bench --release -- 512
```

质量门禁：`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、
`cargo deny check`（app/ 目录）、`cargo audit`。

## 架构要点

- 网络栈：iroh 1.6（ADR-0002），`connectivity` 模块是 iroh 类型唯一出口
- 身份与加密：QUIC TLS 1.3 + Ed25519 设备密钥（ADR-0003）
- 桌面框架：Tauri 2 + React（ADR-0004）；核心 crate 与壳解耦，供 V1.2 Android（UniFFI）复用
- 默认不存储文件于云端；Relay 无持久化缓存；未知设备必须用户确认

## 规划文档导航

1. `01_PRODUCT_OVERVIEW.md` 产品愿景与范围
2. `02_REQUIREMENTS.md` 功能与非功能需求
3. `03_ARCHITECTURE.md` 架构与候选技术
4. `04_NETWORKING_AND_PROTOCOL.md` 网络与协议设计
5. `05_SECURITY_AND_PRIVACY.md` 威胁模型与安全边界
6. `06_UX_UI_BRAND.md` 交互与品牌
7. `07_ROADMAP_V1_TO_V2.md` 路线图
8. `08_WORK_BREAKDOWN.md` 任务拆分
9. `09_ACCEPTANCE_CRITERIA.md` 验收标准
10. `10_DEPLOYMENT_AND_OPERATIONS.md` 部署运维
11. `11_TECH_SPIKES.md` 技术验证
12. `CLAUDE.md` 执行总指引

## 已知限制

- 双设备实测待第二台设备（配对/传输/续传/休眠唤醒人工验收）
- macOS/Linux 未实机验证（CI 矩阵已就绪）
- 浏览器（V1.1）wasm 路线验证受企业 DLP 环境限制，CI 兜底
- 自动更新与代码签名待发布决策