# ADR-0004：桌面应用框架（Tauri 2）

- 状态：已接受
- 决策日期：2026-12-09
- 负责人：用户 + Claude
- 关联：`03_ARCHITECTURE.md`、`08_WORK_BREAKDOWN.md` Phase 1

## 背景

`03_ARCHITECTURE.md` 指定桌面 UI 技术方向为 Tauri 2 + React + TypeScript，核心能力使用 Rust。本次验证确认版本可用性与依赖形态。

## 决策

1. **Tauri 2（当前稳定 2.13.0）+ React 18 + TypeScript + Vite**：UI 壳；Rust workspace 承载核心逻辑（identity/connectivity/transfer/history/policy），Tauri 命令层做桥接。
2. **核心 crate 与 Tauri 分离**：核心逻辑不依赖 tauri 类型，便于 V1.2 Android（UniFFI）复用与纯 Rust 测试。
3. **本地存储 SQLite（rusqlite 0.43）**：设备、任务、历史表；迁移机制自建（版本号 + 幂等迁移脚本，Phase 1 实现）。
4. **许可证**：Tauri Apache-2.0 OR MIT；iroh MIT OR Apache-2.0 —— 产品 LICENSE 待用户确认（风险 R2，Phase 0 出口前确认）。

## 风险

| 风险 | 缓解 |
|---|---|
| Tauri WebView 平台差异（Windows WebView2 / macOS WKWebView / Linux webkitgtk） | Phase 1 建立三平台 CI 编译；UI 交互不依赖平台特有 API |
| 打包体积与自动更新 | V1.0 收尾评估 tauri-updater；先本地打包验证 |

## 回滚路径

UI 壳与核心 crate 解耦；若 Tauri 出现阻塞缺陷，核心能力可迁移至其他壳（Electron/原生），传输与身份模块不受影响。
