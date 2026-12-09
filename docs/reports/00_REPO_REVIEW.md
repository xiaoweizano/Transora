# 仓库现状审查报告（Phase 0 · 任务 1）

- 审查日期：2026-12-09
- 审查范围：`F:\person\Transora` 全部 13 个文件、工具链环境、网络环境
- 结论：**仓库为纯规划状态（0 行代码），可按规划直接进入 Phase 0 技术验证**

## 1. 仓库构成

| 项 | 现状 |
|---|---|
| 版本控制 | 初始无 git 仓库（本次审查中已执行 `git init -b main` 并提交基线） |
| 代码 | 无任何源代码、无构建脚本 |
| 测试 / CI | 无 |
| 许可证 | **无 LICENSE 文件**（规划要求依赖许可证审查，自身许可证未定，见风险 R2） |
| 文档 | 13 份规划文档（README 导航 12 项 + CLAUDE.md），内容互相一致 |

## 2. 规划文档一致性核对

逐份阅读了 `README.md`、`01`~`11`、`CLAUDE.md`，交叉核对结果：

- 产品边界一致：V1.0 仅桌面三平台；浏览器 V1.1；Android V1.2；企业能力 V2.0。
- 安全约束一致：`CLAUDE.md` 的"不可违反约束"与 `05_SECURITY_AND_PRIVACY.md`、`04_NETWORKING_AND_PROTOCOL.md` 的条款一一对应，无冲突。
- 技术候选口径一致：iroh 仅为"优先验证候选"，与 `11_TECH_SPIKES.md` 的"不得跳过验证"要求一致。
- 验收链完整：`08_WORK_BREAKDOWN.md` 每阶段出口对应 `09_ACCEPTANCE_CRITERIA.md` 各版本门槛。

## 3. 工具链环境（Windows 10 Pro 10.0.19045）

| 工具 | 版本 | 评估 |
|---|---|---|
| rustc / cargo | 1.99.1 (2026-10-13) | 满足 Tauri 2 / iroh 1.6 要求 |
| node / npm | v22.14.0 / 10.9.2 | 满足 React + TypeScript 前端要求 |
| git | 2.55.0.windows.5 | 可用 |
| go | 1.27.5 | 可用（控制面候选语言，Phase 0 暂不需要） |
| macOS / Linux | 无实机 | **跨平台互通实测无法在本机完成**（见风险 R1） |

### 网络环境（重要）

- 本机 shell 出口受企业网络管控：内网 DNS（32.1.0.100）对所有外部域名 `Query refused`，无直连公网能力。
- 已确认通过用户提供的代理 `192.168.1.2:7890` 可访问 crates.io / docs.rs。
- 后续 cargo / npm / git 网络操作均需此代理；配置方式见 `docs/reports/01_ENV_NOTES.md`。
- 该网络形态对 PoC 的直接影响：**无法在真实公网环境验证 iroh 官方 Relay（`use_relay_mode()` 默认公共 Relay）与跨 NAT 连接**，Phase 0 采用"本机自建 Relay + 本机双进程互通"方案，真实 NAT 环境验证列入风险记录。

## 4. Phase 0 技术验证计划（对应 `08_WORK_BREAKDOWN.md` Phase 0 与 `11_TECH_SPIKES.md`）

| Spike | 本机可验证范围 | 本机不可验证范围（记录为待办/风险） |
|---|---|---|
| A P2P 网络技术 | iroh 1.6 双进程互通（同机=LAN 模拟）、自托管 Relay 部署与纯转发、备选方案（libp2p 0.57 / quinn 0.11）同机互通、编译通过性 | 跨 NAT 成功率、公网 Relay 延迟/吞吐、网络切换恢复 |
| B 浏览器兼容 | 文档级评估（iroh 1.6 无浏览器端 API，需 WebRTC/网关桥接，结论写入 ADR） | 浏览器实测（V1.1 阶段处理） |
| C Android | 文档级评估（UniFFI 路线） | 实机验证（V1.2 阶段处理） |
| D 文件系统可靠性 | Windows 长路径/特殊字符/符号链接/磁盘满/崩溃恢复单测 | macOS/Linux 行为（CI 三平台后补） |
| E 安全 | 恶意 manifest/路径穿越/文件名注入测试、端到端加密设计（NIKE：X25519+HKDF，非自研算法） | 渗透级测试 |
| F 资源与性能 | 传输吞吐/CPU 基线（Windows 单机） | 三平台对比、打包体积（CI 后补） |

## 5. 风险清单

| ID | 风险 | 影响 | 处置 |
|---|---|---|---|
| R1 | 无 macOS/Linux 实机，三平台互通/打包无法验证 | V1.0 验收（三平台两两互传）受阻 | Windows 优先开发，CI（GitHub Actions 三平台矩阵）建立后由 CI 补编译级验证，实机测试需用户准备设备 |
| R2 | 无 LICENSE 文件 | 第三方依赖许可证合规无法闭环 | Phase 0 结束前与用户确认选型（建议 MIT 或 Apache-2.0） |
| R3 | 企业网络仅经代理出网，且代理稳定性未知 | 依赖拉取中断 | 已验证可用；cargo 全局代理配置落盘（见 01_ENV_NOTES.md） |
| R4 | 规划文档为唯一事实来源，无 CI 强制 | 文档与实现漂移 | ADR 目录建立后，重大决策一律走 ADR |

## 6. 审查后即刻采取的动作

1. `git init -b main`，提交全部规划文档作为基线 commit。
2. 建立 `docs/adr/`（架构决策记录）与 `docs/reports/`（审查与验证报告）。
3. 建立 `poc/` 目录开展 Spike A/D/E 验证。

## 7. 下一步

- 完成 Spike A 的 iroh PoC 与备选方案对比（`poc/`）。
- 输出 ADR-0001（网络栈选型）与 ADR-0002（整体架构基线）。
- 经用户确认后进入 Phase 1（V1.0 基础设施）。
